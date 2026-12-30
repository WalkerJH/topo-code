use anyhow::Result;
use axum::Router;
use axum::extract::ws::{Message as WsMessage, WebSocket, WebSocketUpgrade};
use axum::extract::{Json, Path as AxumPath, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use notify::event::ModifyKind;
use notify::{
    Event as NotifyEvent, EventKind, RecommendedWatcher, RecursiveMode, Watcher,
    recommended_watcher,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeSet, HashMap};
use std::convert::Infallible;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};
use tokio::sync::broadcast;
use tokio_stream::StreamExt;
use tokio_stream::wrappers::BroadcastStream;
mod console;
mod files;
use analysis_cache::lsp::{LspManager, LspServerState, map_position_result_with_index};
use change_model::SystemDelta;
use tower_http::cors::CorsLayer;
use tower_http::services::{ServeDir, ServeFile};

#[derive(Default)]
struct WorktreeDeltaCache {
    /// Keyed by `(canonical repo, head_oid or unborn, working snapshot generation)`.
    key: Option<(PathBuf, Option<String>, u64)>,
    delta: Option<SystemDelta>,
}

#[derive(Default)]
struct FileListCache {
    /// Keyed by `(canonical repo, working snapshot generation)`.
    key: Option<(PathBuf, Option<u64>)>,
    fetched_at: Option<Instant>,
    payload: Option<Arc<files::FileListPayload>>,
}

/// Short TTL so non-indexed file additions/removals (which do not bump the indexed
/// working generation) still show up after reopening the jump plate.
const FILE_LIST_CACHE_TTL: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Serialize)]
struct DeltaUpdatedPayload {
    repo: String,
}

#[derive(Debug, Clone, Serialize)]
struct IndexProgressPayload {
    repo: String,
    phase: String,
    done: usize,
    total: usize,
    elapsed_ms: u64,
    finished: bool,
}

struct ModelCacheEntry {
    fetched_at: Instant,
    models: Vec<agent::ModelInfo>,
}

const MODEL_CACHE_TTL: Duration = Duration::from_secs(600);

struct ActiveRepo {
    repo: Option<PathBuf>,
    phase: String,
    ready: bool,
    error: Option<String>,
    warmup_token: u64,
    watcher: Option<Arc<Mutex<RecommendedWatcher>>>,
    git_watcher: Option<RecommendedWatcher>,
    head_oid: Option<String>,
    head_symbolic_ref: Option<String>,
    head_fingerprint: Option<String>,
    progress: Option<IndexProgressPayload>,
}

struct AppState {
    index_cache: Arc<Mutex<analysis_cache::RepoIndexCache>>,
    latest_worktree_delta: Arc<Mutex<WorktreeDeltaCache>>,
    file_list_cache: Arc<Mutex<FileListCache>>,
    events_tx: broadcast::Sender<DeltaUpdatedPayload>,
    progress_tx: broadcast::Sender<IndexProgressPayload>,
    language_packs: Arc<Mutex<analysis_cache::LanguagePackRegistry>>,
    lsp: Arc<LspManager>,
    console: Arc<console::ConsoleManager>,
    agent: Arc<agent::AgentRuntime>,
    active: Mutex<ActiveRepo>,
    model_cache: Arc<Mutex<HashMap<(String, String), ModelCacheEntry>>>,
    git_lock: tokio::sync::Mutex<()>,
}

/// Runs an async HTTP + SSE server for the Topo Code workspace UI (with CORS enabled).
/// Optionally serves built static UI assets if `dist_dir` is provided.
pub fn run_http_server(repo: Option<PathBuf>, port: u16, dist_dir: Option<PathBuf>) -> Result<()> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    rt.block_on(serve_async(repo, port, dist_dir))
}

const SERVER_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(2);

/// Handle to an embedded server task. Dropping it without calling [`shutdown`](Self::shutdown)
/// detaches the task; consumers should explicitly shut down to reap language servers.
pub struct ServerHandle {
    shutdown_tx: Option<tokio::sync::oneshot::Sender<()>>,
    join: tokio::task::JoinHandle<Result<()>>,
    lsp: Arc<LspManager>,
    console: Arc<console::ConsoleManager>,
}

impl ServerHandle {
    pub async fn shutdown(mut self) -> Result<()> {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        let mut join = self.join;
        let result = match tokio::time::timeout(SERVER_SHUTDOWN_TIMEOUT, &mut join).await {
            Ok(Ok(result)) => result,
            Ok(Err(err)) => Err(anyhow::anyhow!("server task join error: {err}")),
            Err(_) => {
                join.abort();
                let _ = join.await;
                Ok(())
            }
        };
        self.console.shutdown_all();
        self.lsp.shutdown_all().await;
        result
    }
}

/// Binds the HTTP + SSE server (pass `port = 0` for an ephemeral port) and spawns it
/// on the current Tokio runtime, returning the bound port and a graceful shutdown handle.
pub async fn spawn_server(
    repo: Option<PathBuf>,
    port: u16,
    dist_dir: Option<PathBuf>,
) -> Result<(u16, ServerHandle)> {
    let (listener, bound_port, app, state) = prepare_server(repo, port, dist_dir).await?;
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel();
    let lsp = state.lsp.clone();
    let console = state.console.clone();
    let join = tokio::spawn(async move {
        axum::serve(listener, app)
            .with_graceful_shutdown(async move {
                let _ = shutdown_rx.await;
            })
            .await?;
        Ok(())
    });
    Ok((
        bound_port,
        ServerHandle {
            shutdown_tx: Some(shutdown_tx),
            join,
            lsp,
            console,
        },
    ))
}

async fn serve_async(repo: Option<PathBuf>, port: u16, dist_dir: Option<PathBuf>) -> Result<()> {
    let (listener, bound_port, app, state) = prepare_server(repo, port, dist_dir).await?;
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel();
    let mut join = tokio::spawn(async move {
        axum::serve(listener, app)
            .with_graceful_shutdown(async move {
                let _ = shutdown_rx.await;
            })
            .await?;
        Ok::<(), anyhow::Error>(())
    });
    eprintln!("topo-code server listening on http://127.0.0.1:{bound_port}");
    shutdown_signal().await;
    let _ = shutdown_tx.send(());
    let result = match tokio::time::timeout(SERVER_SHUTDOWN_TIMEOUT, &mut join).await {
        Ok(Ok(result)) => result,
        Ok(Err(err)) => Err(anyhow::anyhow!("server task join error: {err}")),
        Err(_) => {
            join.abort();
            let _ = join.await;
            Ok(())
        }
    };
    state.console.shutdown_all();
    state.lsp.shutdown_all().await;
    result
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        if let Ok(mut terminate) = signal(SignalKind::terminate()) {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = terminate.recv() => {}
            }
        } else {
            let _ = tokio::signal::ctrl_c().await;
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

async fn prepare_server(
    repo: Option<PathBuf>,
    port: u16,
    dist_dir: Option<PathBuf>,
) -> Result<(tokio::net::TcpListener, u16, Router, Arc<AppState>)> {
    code_analysis::init_thread_pool(None);
    let canonical_repo = match repo {
        Some(repo) => Some(repo_git::canonical_git_repo(&repo)?),
        None => None,
    };
    let (events_tx, _) = broadcast::channel::<DeltaUpdatedPayload>(64);
    let (progress_tx, _) = broadcast::channel::<IndexProgressPayload>(64);
    let index_cache = Arc::new(Mutex::new(analysis_cache::RepoIndexCache::open_default()));
    let latest_worktree_delta = Arc::new(Mutex::new(WorktreeDeltaCache::default()));
    let file_list_cache = Arc::new(Mutex::new(FileListCache::default()));
    let language_packs_registry = analysis_cache::LanguagePackRegistry::open_default();
    let language_packs = Arc::new(Mutex::new(language_packs_registry));
    let lsp = LspManager::new(language_packs.clone());
    let console = Arc::new(console::ConsoleManager::new());
    let agent = Arc::new(agent::AgentRuntime::new(index_cache.clone()));

    let state = Arc::new(AppState {
        index_cache,
        latest_worktree_delta,
        file_list_cache,
        events_tx,
        progress_tx,
        language_packs,
        lsp,
        console,
        agent,
        active: Mutex::new(ActiveRepo {
            repo: canonical_repo.clone(),
            phase: if canonical_repo.is_some() {
                "manifest_verification".to_string()
            } else {
                "idle".to_string()
            },
            ready: false,
            error: None,
            warmup_token: 0,
            watcher: None,
            git_watcher: None,
            head_oid: None,
            head_symbolic_ref: None,
            head_fingerprint: None,
            progress: None,
        }),
        model_cache: Arc::new(Mutex::new(HashMap::new())),
        git_lock: tokio::sync::Mutex::new(()),
    });

    if let Some(repo) = &canonical_repo {
        activate_repo(state.clone(), repo).await?;
    }

    let mut app = Router::new()
        .route("/api/health", get(handle_health))
        .route("/api/repo/load", post(handle_repo_load))
        .route("/api/delta", get(handle_delta))
        .route("/api/neighborhood", get(handle_neighborhood))
        .route("/api/symbol", get(handle_symbol_detail))
        .route("/api/file-lines", get(handle_file_lines))
        .route("/api/files/tree", get(handle_files_tree))
        .route("/api/files/list", get(handle_files_list))
        .route("/api/files/read", get(handle_files_read))
        .route("/api/files/save", post(handle_files_save))
        .route("/api/files/search", post(handle_files_search))
        .route("/api/files/replace", post(handle_files_replace))
        .route(
            "/api/editor/buffer",
            post(handle_editor_buffer).put(handle_editor_buffer),
        )
        .route(
            "/api/index/repos",
            get(handle_index_repos_list).delete(handle_index_repos_delete),
        )
        .route("/api/language-packs", get(handle_language_packs_list))
        .route(
            "/api/language-packs/configure",
            post(handle_language_packs_configure),
        )
        .route(
            "/api/language-packs/{id}/install",
            post(handle_language_pack_install),
        )
        .route(
            "/api/language-packs/{id}",
            delete(handle_language_pack_remove),
        )
        .route("/api/semantic/status", get(handle_semantic_status))
        .route("/api/semantic/position", get(handle_semantic_position))
        .route("/api/events", get(handle_events))
        .route("/api/agent/state", get(handle_agent_state))
        .route("/api/agent/prompt", post(handle_agent_prompt))
        .route("/api/agent/stop", post(handle_agent_stop))
        .route("/api/agent/reset", post(handle_agent_reset))
        .route("/api/agent/sessions", get(handle_agent_sessions_list))
        .route(
            "/api/agent/sessions/{id}",
            delete(handle_agent_session_delete).patch(handle_agent_session_update),
        )
        .route(
            "/api/agent/sessions/{id}/load",
            post(handle_agent_session_load),
        )
        .route(
            "/api/agent/sessions/{id}/resolve",
            post(handle_agent_session_resolve).put(handle_agent_session_resolve),
        )
        .route(
            "/api/agent/sessions/{id}/unresolve",
            post(handle_agent_session_unresolve).put(handle_agent_session_unresolve),
        )
        .route(
            "/api/agent/sessions/{id}/unanchor",
            post(handle_agent_session_unanchor),
        )
        .route(
            "/api/agent/settings",
            get(handle_agent_settings_get).put(handle_agent_settings_put),
        )
        .route(
            "/api/agent/recent-models",
            get(handle_agent_recent_models_get).post(handle_agent_recent_models_post),
        )
        .route(
            "/api/agent/model-providers",
            get(handle_agent_model_providers_list).post(handle_agent_model_providers_upsert),
        )
        .route(
            "/api/agent/model-providers/deactivate",
            post(handle_agent_model_providers_deactivate),
        )
        .route(
            "/api/agent/model-providers/{id}/activate",
            post(handle_agent_model_providers_activate),
        )
        .route(
            "/api/agent/model-providers/{id}",
            delete(handle_agent_model_providers_delete),
        )
        .route(
            "/api/agent/search-providers",
            get(handle_agent_search_providers_list).post(handle_agent_search_providers_upsert),
        )
        .route(
            "/api/agent/search-providers/deactivate",
            post(handle_agent_search_providers_deactivate),
        )
        .route(
            "/api/agent/search-providers/{id}/activate",
            post(handle_agent_search_providers_activate),
        )
        .route(
            "/api/agent/search-providers/{id}",
            delete(handle_agent_search_providers_delete),
        )
        .route(
            "/api/console/sessions",
            get(handle_console_sessions_list).post(handle_console_session_create),
        )
        .route(
            "/api/console/sessions/{id}",
            delete(handle_console_session_delete),
        )
        .route(
            "/api/console/sessions/{id}/ws",
            get(handle_console_session_ws),
        )
        .route("/api/git/status", get(handle_git_status))
        .route("/api/git/info", get(handle_git_info))
        .route("/api/git/branches", get(handle_git_branches))
        .route("/api/git/stage", post(handle_git_stage))
        .route("/api/git/stash", post(handle_git_stash))
        .route("/api/git/stash/apply", post(handle_git_stash_apply))
        .route("/api/git/commit", post(handle_git_commit))
        .route("/api/git/switch", post(handle_git_switch))
        .route("/api/git/fetch", post(handle_git_fetch))
        .route("/api/git/pull", post(handle_git_pull))
        .route("/api/git/pull-branch", post(handle_git_pull_branch))
        .route("/api/git/push", post(handle_git_push))
        .route("/api/agent/models", get(handle_agent_models))
        .with_state(state.clone());

    if let Some(dist) = dist_dir {
        let index_html = dist.join("index.html");
        app = app.fallback_service(ServeDir::new(dist).fallback(ServeFile::new(index_html)));
    }

    let app = app.layer(CorsLayer::permissive());
    let addr = format!("127.0.0.1:{port}");
    let listener = tokio::net::TcpListener::bind(&addr)
        .await
        .map_err(|e| anyhow::anyhow!("failed to bind {addr}: {e}"))?;
    let bound_port = listener.local_addr()?.port();
    Ok((listener, bound_port, app, state))
}

async fn activate_repo(state: Arc<AppState>, requested: &Path) -> Result<PathBuf> {
    let canonical = repo_git::canonical_git_repo(requested)?;
    let persisted_head = state
        .index_cache
        .lock()
        .ok()
        .and_then(|cache| cache.load_head_identity(&canonical));
    let previous_repo = state
        .active
        .lock()
        .ok()
        .and_then(|active| active.repo.clone());
    if let Some(previous) = &previous_repo
        && previous != &canonical
    {
        state.console.close_repo(previous);
        state.lsp.stop_repo(previous);
        if let Ok(mut dirty) = state.agent.dirty_buffers().lock() {
            dirty.clear_repo(previous);
        }
    }
    let token = {
        let mut active = state
            .active
            .lock()
            .map_err(|_| anyhow::anyhow!("active repo mutex poisoned"))?;
        active.warmup_token = active.warmup_token.wrapping_add(1);
        // Dropping the previous watchers stops watching the old repo immediately.
        active.watcher = None;
        active.git_watcher = None;
        active.repo = Some(canonical.clone());
        active.phase = "manifest_verification".to_string();
        active.ready = false;
        active.error = None;
        active.progress = None;
        active.head_oid = persisted_head.as_ref().and_then(|h| h.head_oid.clone());
        active.head_symbolic_ref = persisted_head.as_ref().and_then(|h| h.symbolic_ref.clone());
        active.head_fingerprint = persisted_head.as_ref().map(|h| h.fingerprint.clone());
        active.warmup_token
    };
    if let Ok(mut cache) = state.latest_worktree_delta.lock() {
        cache.key = None;
        cache.delta = None;
    }
    // Repo load clears active session binding / stops any in-flight agent run.
    state.agent.reset();
    if let Ok(mut cache) = state.index_cache.lock() {
        cache.require_hash_verification(&canonical);
    }

    let watcher = spawn_repo_watcher(state.clone(), &canonical, token);
    let git_watcher = spawn_git_metadata_watcher(state.clone(), &canonical, token);
    if let Ok(mut active) = state.active.lock()
        && active.warmup_token == token
        && active.repo.as_deref() == Some(canonical.as_path())
    {
        active.watcher = watcher;
        active.git_watcher = git_watcher;
    }
    spawn_warmup(state.clone(), canonical.clone(), token);
    Ok(canonical)
}

fn is_current_active(state: &AppState, repo: &Path, token: u64) -> bool {
    state
        .active
        .lock()
        .is_ok_and(|active| active.warmup_token == token && active.repo.as_deref() == Some(repo))
}

fn emit_progress(
    state: &AppState,
    repo: &Path,
    token: Option<u64>,
    phase: &str,
    done: usize,
    total: usize,
    elapsed_ms: u64,
    finished: bool,
) {
    if let Some(token) = token
        && !is_current_active(state, repo, token)
    {
        return;
    }
    let payload = IndexProgressPayload {
        repo: repo.to_string_lossy().to_string(),
        phase: phase.to_string(),
        done,
        total,
        elapsed_ms,
        finished,
    };
    if let Ok(mut active) = state.active.lock()
        && active.repo.as_deref() == Some(repo)
        && token.is_none_or(|token| active.warmup_token == token)
    {
        active.progress = Some(payload.clone());
    }
    let _ = state.progress_tx.send(payload);
}

fn fail_warmup(state: &Arc<AppState>, repo: &Path, token: u64, message: String) {
    eprintln!(
        "topo-code: snapshot warmup failed for {}: {message}",
        repo.display()
    );
    if let Ok(mut active) = state.active.lock()
        && active.warmup_token == token
        && active.repo.as_deref() == Some(repo)
    {
        active.ready = false;
        active.phase = "error".to_string();
        active.error = Some(message);
    }
    emit_progress(state, repo, Some(token), "error", 0, 0, 0, true);
}

fn spawn_warmup(state: Arc<AppState>, repo: PathBuf, token: u64) {
    let repo_label = repo.to_string_lossy().to_string();
    tokio::spawn(async move {
        const WARMUP_BATCH_SIZE: usize = 16;
        const WARMUP_PACING: Duration = Duration::from_millis(25);
        let started_at = Instant::now();
        let elapsed = || started_at.elapsed().as_millis() as u64;

        emit_progress(
            &state,
            &repo,
            Some(token),
            "manifest_verification",
            0,
            0,
            elapsed(),
            false,
        );

        let state_c = state.clone();
        let repo_c = repo.clone();
        let verify =
            tokio::task::spawn_blocking(move || -> Result<code_analysis::IndexBatchStatus> {
                let mut cache = state_c
                    .index_cache
                    .lock()
                    .map_err(|_| anyhow::anyhow!("index cache poisoned"))?;
                cache.verify_manifest(&repo_c)
            })
            .await;
        let status = match verify {
            Ok(Ok(status)) => status,
            Ok(Err(e)) => {
                fail_warmup(&state, &repo, token, format!("{e:#}"));
                return;
            }
            Err(e) => {
                fail_warmup(&state, &repo, token, format!("warmup task join error: {e}"));
                return;
            }
        };
        if !is_current_active(&state, &repo, token) {
            return;
        }
        let supported_total = status.stats.reused_files + status.total_files;
        emit_progress(
            &state,
            &repo,
            Some(token),
            "manifest_verification",
            supported_total,
            supported_total,
            elapsed(),
            false,
        );

        let mut last_done = supported_total;
        let mut last_total = supported_total;
        if status.has_more {
            emit_progress(
                &state,
                &repo,
                Some(token),
                "context_build",
                0,
                status.total_files,
                elapsed(),
                false,
            );
            let mut has_more = true;
            while has_more {
                if !is_current_active(&state, &repo, token) {
                    return;
                }
                let state_c = state.clone();
                let repo_c = repo.clone();
                let step = tokio::task::spawn_blocking(
                    move || -> Result<code_analysis::IndexBatchStatus> {
                        let mut cache = state_c
                            .index_cache
                            .lock()
                            .map_err(|_| anyhow::anyhow!("index cache poisoned"))?;
                        cache.refresh_batch(&repo_c, WARMUP_BATCH_SIZE)
                    },
                )
                .await;
                match step {
                    Ok(Ok(status)) => {
                        last_done = status.done_files;
                        last_total = status.total_files;
                        emit_progress(
                            &state,
                            &repo,
                            Some(token),
                            "context_build",
                            status.done_files,
                            status.total_files,
                            elapsed(),
                            false,
                        );
                        has_more = status.has_more;
                        if has_more {
                            tokio::time::sleep(WARMUP_PACING).await;
                        }
                    }
                    Ok(Err(e)) => {
                        fail_warmup(&state, &repo, token, format!("{e:#}"));
                        return;
                    }
                    Err(e) => {
                        fail_warmup(
                            &state,
                            &repo,
                            token,
                            format!("context build task join error: {e}"),
                        );
                        return;
                    }
                }
            }
        } else {
            emit_progress(
                &state,
                &repo,
                Some(token),
                "context_build",
                supported_total,
                supported_total,
                elapsed(),
                false,
            );
        }

        emit_progress(
            &state,
            &repo,
            Some(token),
            "head_resolution",
            0,
            1,
            elapsed(),
            false,
        );
        // Resolve current HEAD identity (unborn HEAD is an explicit empty base state).
        let repo_c = repo.clone();
        let head_resolved =
            tokio::task::spawn_blocking(move || repo_git::read_head_identity(&repo_c)).await;
        if !is_current_active(&state, &repo, token) {
            return;
        }
        let identity = match head_resolved {
            Ok(Ok(identity)) => identity,
            Ok(Err(e)) => {
                fail_warmup(
                    &state,
                    &repo,
                    token,
                    format!("HEAD resolution failed: {e:#}"),
                );
                return;
            }
            Err(e) => {
                fail_warmup(
                    &state,
                    &repo,
                    token,
                    format!("HEAD resolution join error: {e}"),
                );
                return;
            }
        };
        if let Ok(mut cache) = state.index_cache.lock() {
            let _ = cache.store_head_identity(&repo, &identity);
        }
        let became_ready = if let Ok(mut active) = state.active.lock() {
            if active.warmup_token == token && active.repo.as_deref() == Some(repo.as_path()) {
                active.head_oid = identity.head_oid.clone();
                active.head_symbolic_ref = identity.symbolic_ref.clone();
                active.head_fingerprint = Some(identity.fingerprint.clone());
                active.ready = true;
                active.phase = "ready".to_string();
                active.error = None;
                true
            } else {
                false
            }
        } else {
            false
        };
        if became_ready {
            emit_progress(
                &state,
                &repo,
                Some(token),
                "ready",
                last_done.max(last_total),
                last_done.max(last_total),
                elapsed(),
                true,
            );
        }
        let _ = repo_label;
    });
}

#[derive(Debug, Deserialize)]
struct RepoLoadRequest {
    repo: String,
}

async fn handle_repo_load(
    State(state): State<Arc<AppState>>,
    Json(req): Json<RepoLoadRequest>,
) -> Response {
    let repo = req.repo.trim();
    if repo.is_empty() {
        return json_err(anyhow::anyhow!("repo must not be empty"));
    }
    match activate_repo(state.clone(), Path::new(repo)).await {
        Ok(_) => json_ok(active_status_json(&state).to_string()),
        Err(e) => json_err(e),
    }
}

/// Cheap request-boundary HEAD check (no git subprocess for normal repos). Updates active
/// HEAD identity, persists it, invalidates the worktree delta cache, and emits refresh on change.
fn refresh_head_identity(state: &AppState, repo: &Path) -> Result<bool> {
    let identity = repo_git::read_head_identity(repo)?;
    let (changed, was_ready) = {
        let Ok(mut active) = state.active.lock() else {
            return Err(anyhow::anyhow!("active repo mutex poisoned"));
        };
        if active.repo.as_deref() != Some(repo) {
            return Ok(false);
        }
        let changed = active.head_oid != identity.head_oid
            || active.head_symbolic_ref != identity.symbolic_ref
            || active.head_fingerprint.as_deref() != Some(identity.fingerprint.as_str());
        let was_ready = active.ready;
        if changed {
            active.head_oid = identity.head_oid.clone();
            active.head_symbolic_ref = identity.symbolic_ref.clone();
            active.head_fingerprint = Some(identity.fingerprint.clone());
        }
        (changed, was_ready)
    };
    if changed {
        if let Ok(mut cache) = state.index_cache.lock() {
            let _ = cache.store_head_identity(repo, &identity);
        }
        if let Ok(mut cache) = state.latest_worktree_delta.lock() {
            cache.key = None;
            cache.delta = None;
        }
        if was_ready {
            let _ = state.events_tx.send(DeltaUpdatedPayload {
                repo: repo.to_string_lossy().to_string(),
            });
        }
    }
    Ok(changed)
}

fn is_ref_metadata_path(path: &Path, git_dir: &Path, common_dir: &Path, reftable: bool) -> bool {
    let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    if file_name.ends_with(".lock") || file_name.contains(".tmp") {
        return false;
    }
    if path == git_dir.join("HEAD") || path == common_dir.join("packed-refs") {
        return true;
    }
    if reftable {
        // Reftable ref data lives under `reftable/` (shared `common_dir` table stack; the
        // per-worktree `git_dir` only holds HEAD, which is handled above).
        return path.starts_with(&common_dir.join("reftable"))
            || path.starts_with(&git_dir.join("reftable"));
    }
    let common_refs = common_dir.join("refs");
    if path.starts_with(&common_refs) {
        return true;
    }
    if git_dir != common_dir && path.starts_with(git_dir.join("refs")) {
        return true;
    }
    false
}

fn spawn_git_metadata_watcher(
    state: Arc<AppState>,
    repo: &Path,
    token: u64,
) -> Option<RecommendedWatcher> {
    let reftable = repo_git::is_reftable_repo(repo);
    let (Some(git_dir), Some(common_dir)) = repo_git::resolve_git_layout(repo) else {
        return None;
    };
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<()>();
    let git_dir_cb = git_dir.clone();
    let common_dir_cb = common_dir.clone();
    let mut watcher = recommended_watcher(move |res: notify::Result<NotifyEvent>| {
        let Ok(ev) = res else { return };
        if is_mutating_event(&ev)
            && ev
                .paths
                .iter()
                .any(|p| is_ref_metadata_path(p, &git_dir_cb, &common_dir_cb, reftable))
        {
            let _ = tx.send(());
        }
    })
    .ok()?;

    if watcher
        .watch(&git_dir, RecursiveMode::NonRecursive)
        .is_err()
    {
        return None;
    }
    if common_dir != git_dir {
        let _ = watcher.watch(&common_dir, RecursiveMode::NonRecursive);
    }
    if reftable {
        // Reftable tables/tables.list are written under `common_dir/reftable` (per-worktree
        // `git_dir` only holds HEAD, which is covered by the non-recursive git_dir watch).
        if common_dir.join("reftable").is_dir() {
            let _ = watcher.watch(&common_dir.join("reftable"), RecursiveMode::NonRecursive);
        }
        if git_dir != common_dir && git_dir.join("reftable").is_dir() {
            let _ = watcher.watch(&git_dir.join("reftable"), RecursiveMode::NonRecursive);
        }
    } else {
        for refs_root in [common_dir.join("refs"), git_dir.join("refs")] {
            if refs_root.is_dir() {
                let _ = watcher.watch(&refs_root, RecursiveMode::Recursive);
            }
        }
    }

    let repo = repo.to_path_buf();
    tokio::spawn(async move {
        const DEBOUNCE: Duration = Duration::from_millis(120);
        while rx.recv().await.is_some() {
            let started = Instant::now();
            while started.elapsed() < DEBOUNCE {
                let remaining = DEBOUNCE - started.elapsed();
                if tokio::time::timeout(remaining, rx.recv()).await.is_err() {
                    break;
                }
            }
            if !is_current_active(&state, &repo, token) {
                return;
            }
            if let Err(e) = refresh_head_identity(&state, &repo) {
                eprintln!(
                    "topo-code: HEAD metadata refresh failed for {}: {e:#}",
                    repo.display()
                );
            }
        }
    });
    Some(watcher)
}

/// Returns the cached worktree-vs-HEAD delta for the indexed working snapshot, keyed by
/// `(repo, head_oid, working_generation)`. Runs the request-boundary HEAD fingerprint check.
fn get_worktree_delta(state: &Arc<AppState>, repo: &Path) -> Result<SystemDelta> {
    let _ = refresh_head_identity(state, repo)?;
    let identity = {
        let active = state
            .active
            .lock()
            .map_err(|_| anyhow::anyhow!("active repo mutex poisoned"))?;
        if active.repo.as_deref() != Some(repo) {
            anyhow::bail!("repo not loaded/active: {}", repo.display());
        }
        repo_git::HeadIdentity {
            head_oid: active.head_oid.clone(),
            symbolic_ref: active.head_symbolic_ref.clone(),
            fingerprint: active.head_fingerprint.clone().unwrap_or_default(),
        }
    };
    let repo_key = std::fs::canonicalize(repo).unwrap_or_else(|_| repo.to_path_buf());
    let mut index_cache = state
        .index_cache
        .lock()
        .map_err(|_| anyhow::anyhow!("index cache poisoned"))?;
    if !index_cache.is_warm(repo) {
        anyhow::bail!("working snapshot index is not ready");
    }
    let generation = index_cache
        .working_generation(repo)
        .ok_or_else(|| anyhow::anyhow!("working manifest is not available"))?;
    let key = (repo_key, identity.head_oid.clone(), generation);
    if let Ok(cache) = state.latest_worktree_delta.lock()
        && cache.key.as_ref() == Some(&key)
        && let Some(delta) = &cache.delta
    {
        return Ok(delta.clone());
    }
    let delta = index_cache.compute_snapshot_delta(repo, "HEAD", None)?;
    drop(index_cache);
    if let Ok(mut cache) = state.latest_worktree_delta.lock() {
        cache.key = Some(key);
        cache.delta = Some(delta.clone());
    }
    Ok(delta)
}

fn is_mutating_event(ev: &NotifyEvent) -> bool {
    matches!(
        ev.kind,
        EventKind::Create(_)
            | EventKind::Remove(_)
            | EventKind::Modify(ModifyKind::Data(_) | ModifyKind::Name(_) | ModifyKind::Any)
    )
}

enum RepoWatcherMsg {
    Paths(Vec<PathBuf>),
    Rescan,
}

fn spawn_repo_watcher(
    state: Arc<AppState>,
    repo: &Path,
    token: u64,
) -> Option<Arc<Mutex<RecommendedWatcher>>> {
    let repo = repo_git::canonical_git_repo(repo).ok()?;
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<RepoWatcherMsg>();
    let mut watcher = recommended_watcher(move |res: notify::Result<NotifyEvent>| {
        let Ok(ev) = res else { return };
        if ev.need_rescan() {
            let _ = tx.send(RepoWatcherMsg::Rescan);
        }
        if is_mutating_event(&ev) && !ev.paths.is_empty() {
            let _ = tx.send(RepoWatcherMsg::Paths(ev.paths));
        }
    })
    .ok()?;

    if watch_relevant_dirs(&mut watcher, &repo).is_err() {
        return None;
    }

    let watcher = Arc::new(Mutex::new(watcher));
    let watcher_weak: Weak<Mutex<RecommendedWatcher>> = Arc::downgrade(&watcher);
    let repo_label = repo.to_string_lossy().to_string();
    tokio::spawn(async move {
        const IDLE_DEBOUNCE: Duration = Duration::from_millis(400);
        const MAX_BURST_WAIT: Duration = Duration::from_millis(1500);

        while let Some(first) = rx.recv().await {
            let burst_start = Instant::now();
            let mut last_event_at = burst_start;
            let mut needs_rescan = false;
            let mut raw_paths: Vec<PathBuf> = Vec::new();
            match first {
                RepoWatcherMsg::Paths(paths) => raw_paths.extend(paths),
                RepoWatcherMsg::Rescan => needs_rescan = true,
            }
            while let Ok(more) = rx.try_recv() {
                match more {
                    RepoWatcherMsg::Paths(paths) => raw_paths.extend(paths),
                    RepoWatcherMsg::Rescan => needs_rescan = true,
                }
                last_event_at = Instant::now();
            }

            loop {
                let since_last = last_event_at.elapsed();
                let since_start = burst_start.elapsed();
                if since_last >= IDLE_DEBOUNCE || since_start >= MAX_BURST_WAIT {
                    break;
                }
                let wait_for = (IDLE_DEBOUNCE - since_last).min(MAX_BURST_WAIT - since_start);
                tokio::select! {
                    msg = rx.recv() => {
                        let Some(more) = msg else {
                            return;
                        };
                        match more {
                            RepoWatcherMsg::Paths(paths) => raw_paths.extend(paths),
                            RepoWatcherMsg::Rescan => needs_rescan = true,
                        }
                        last_event_at = Instant::now();
                    }
                    _ = tokio::time::sleep(wait_for) => {
                        break;
                    }
                }
            }

            if !is_current_active(&state, &repo, token) {
                return;
            }

            if needs_rescan {
                if let Some(w) = watcher_weak.upgrade()
                    && let Ok(mut w) = w.lock()
                {
                    let _ = watch_relevant_dirs(&mut *w, &repo);
                }
                let state_c = state.clone();
                let repo_c = repo.clone();
                let step = tokio::task::spawn_blocking(
                    move || -> Result<code_analysis::IndexRefreshStats> {
                        let mut cache = state_c
                            .index_cache
                            .lock()
                            .map_err(|_| anyhow::anyhow!("index cache poisoned"))?;
                        cache.safety_net_reconcile(&repo_c)
                    },
                )
                .await;
                if let Ok(Ok(stats)) = step
                    && (stats.parsed_files > 0 || stats.removed_files > 0)
                {
                    if !is_current_active(&state, &repo, token) {
                        return;
                    }
                    if let Ok(mut cache) = state.latest_worktree_delta.lock() {
                        cache.key = None;
                        cache.delta = None;
                    }
                    let _ = state.events_tx.send(DeltaUpdatedPayload {
                        repo: repo_label.clone(),
                    });
                }
                continue;
            }

            let classifier = code_analysis::FileClassifier::new(&repo);
            let mut discovered_files: Vec<PathBuf> = Vec::new();
            let mut relevant: BTreeSet<String> = BTreeSet::new();
            let mut unindexed_relevant: BTreeSet<String> = BTreeSet::new();
            for path in raw_paths {
                let rel = path
                    .strip_prefix(&repo)
                    .ok()
                    .map(|p| p.to_string_lossy().replace('\\', "/"))
                    .or_else(|| {
                        path.to_string_lossy()
                            .strip_prefix(&format!("{}/", repo_label))
                            .map(|p| p.replace('\\', "/"))
                    });
                let Some(rel) = rel else { continue };
                if rel.is_empty() {
                    continue;
                }
                if code_analysis::is_structural_path(&rel) {
                    relevant.insert(rel);
                    continue;
                }
                if rel.starts_with(".git/") || rel == ".git" {
                    continue;
                }
                if path.is_dir() && !classifier.is_indexed_ignored_dir(&rel) {
                    if let Some(w) = watcher_weak.upgrade()
                        && let Ok(mut w) = w.lock()
                    {
                        let _ = watch_relevant_dirs_from(
                            &mut *w,
                            &repo,
                            &path,
                            &classifier,
                            Some(&mut discovered_files),
                        );
                    }
                    continue;
                }
                if classifier.is_supported(&rel)
                    || classifier.is_supported_path_ignoring_existence(&rel)
                {
                    relevant.insert(rel);
                } else if !path.is_dir() && !classifier.is_indexed_ignored(&rel) {
                    unindexed_relevant.insert(rel);
                }
            }
            for path in discovered_files {
                let Ok(rel) = path.strip_prefix(&repo) else {
                    continue;
                };
                let rel = rel.to_string_lossy().replace('\\', "/");
                if code_analysis::is_structural_path(&rel) || classifier.is_supported(&rel) {
                    relevant.insert(rel);
                } else if !path.is_dir() && !classifier.is_indexed_ignored(&rel) {
                    unindexed_relevant.insert(rel);
                }
            }
            if relevant.is_empty() && unindexed_relevant.is_empty() {
                continue;
            }

            let state_c = state.clone();
            let repo_c = repo.clone();
            let has_structural = relevant
                .iter()
                .any(|path| code_analysis::is_structural_path(path));
            let has_unindexed = !unindexed_relevant.is_empty();
            let paths_for_semantic: Vec<String> = relevant.iter().cloned().collect();
            let paths: Vec<String> = relevant.into_iter().chain(unindexed_relevant).collect();
            let sync_res =
                tokio::task::spawn_blocking(move || -> Result<code_analysis::IndexRefreshStats> {
                    let mut cache = state_c
                        .index_cache
                        .lock()
                        .map_err(|_| anyhow::anyhow!("index cache poisoned"))?;
                    cache.sync_paths(&repo_c, &paths)
                })
                .await;
            if let Ok(Ok(stats)) = sync_res
                && (has_structural
                    || has_unindexed
                    || stats.parsed_files > 0
                    || stats.removed_files > 0)
            {
                if !is_current_active(&state, &repo, token) {
                    return;
                }
                if let Ok(mut cache) = state.latest_worktree_delta.lock() {
                    cache.key = None;
                    cache.delta = None;
                }
                if !paths_for_semantic.is_empty() {
                    state.lsp.sync_paths(&repo, &paths_for_semantic);
                }
                let _ = state.events_tx.send(DeltaUpdatedPayload {
                    repo: repo_label.clone(),
                });
            }
        }
    });

    Some(watcher)
}

fn watch_relevant_dirs(watcher: &mut dyn Watcher, root: &Path) -> notify::Result<()> {
    let classifier = code_analysis::FileClassifier::new(root);
    watch_relevant_dirs_from(watcher, root, root, &classifier, None)
}

fn watch_relevant_dirs_from(
    watcher: &mut dyn Watcher,
    root: &Path,
    start: &Path,
    classifier: &code_analysis::FileClassifier,
    mut collected_files: Option<&mut Vec<PathBuf>>,
) -> notify::Result<()> {
    let mut stack = vec![start.to_path_buf()];
    while let Some(dir) = stack.pop() {
        watcher.watch(&dir, RecursiveMode::NonRecursive)?;
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if !path.is_dir() {
                    if let Some(files) = collected_files.as_deref_mut() {
                        files.push(path);
                    }
                    continue;
                }
                if path.file_name().and_then(|n| n.to_str()) == Some(".git") {
                    // Watch `.git/info/exclude` explicitly for git-exclude eligibility changes.
                    let info = path.join("info");
                    if info.is_dir() {
                        let _ = watcher.watch(&info, RecursiveMode::NonRecursive);
                    }
                    continue;
                }
                let Ok(rel) = path.strip_prefix(root) else {
                    continue;
                };
                let rel = rel.to_string_lossy().replace('\\', "/");
                if classifier.is_indexed_ignored_dir(&rel) {
                    continue;
                }
                stack.push(path);
            }
        }
    }
    Ok(())
}

fn json_ok(body: String) -> Response {
    (StatusCode::OK, [("Content-Type", "application/json")], body).into_response()
}

fn json_err(err: anyhow::Error) -> Response {
    json_error_status(StatusCode::BAD_REQUEST, &err.to_string())
}

fn json_error_status(status: StatusCode, message: &str) -> Response {
    (
        status,
        [("Content-Type", "application/json")],
        json!({ "error": message }).to_string(),
    )
        .into_response()
}

fn snapshot_not_ready_response(repo: &Path, phase: &str, message: &str) -> Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        [("Content-Type", "application/json")],
        json!({
            "error_code": "snapshot_not_ready",
            "repo": repo.to_string_lossy(),
            "message": message,
            "phase": phase,
        })
        .to_string(),
    )
        .into_response()
}

/// Serializes `value` to a JSON response, mapping serialization failures to a
/// client error instead of panicking inside an HTTP handler.
fn serialize_json<T: serde::Serialize>(value: &T) -> Response {
    match serde_json::to_string(value) {
        Ok(body) => json_ok(body),
        Err(e) => json_err(anyhow::anyhow!("response serialization failed: {e}")),
    }
}

fn active_status_json(state: &AppState) -> serde_json::Value {
    let (repo, ready, phase, error, progress) = match state.active.lock() {
        Ok(active) => (
            active.repo.clone(),
            active.ready,
            active.phase.clone(),
            active.error.clone(),
            active.progress.clone(),
        ),
        Err(_) => (
            None,
            false,
            "error".to_string(),
            Some("active repo mutex poisoned".to_string()),
            None,
        ),
    };
    let generation = repo.as_deref().and_then(|repo| {
        state
            .index_cache
            .lock()
            .ok()
            .and_then(|cache| cache.working_generation(repo))
    });
    let repo_json = repo.map(|p| p.to_string_lossy().to_string());
    json!({
        "repo": repo_json,
        "ready": ready,
        "phase": phase,
        "error": error,
        "working_generation": generation,
        "warmup": progress,
    })
}

fn active_repo_path(state: &AppState) -> Option<PathBuf> {
    state
        .active
        .lock()
        .ok()
        .and_then(|active| active.repo.clone())
}

fn no_active_repo_response() -> Response {
    json_error_status(StatusCode::CONFLICT, "no repository loaded/active")
}

fn requested_repo_from_params(
    state: &AppState,
    params: &HashMap<String, String>,
) -> Option<PathBuf> {
    params
        .get("repo")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| active_repo_path(state))
}

fn require_active_repo(state: &AppState, requested: &Path) -> Result<PathBuf, Response> {
    let canonical = std::fs::canonicalize(requested).unwrap_or_else(|_| requested.to_path_buf());
    let active = state.active.lock().map_err(|_| {
        json_error_status(
            StatusCode::INTERNAL_SERVER_ERROR,
            "active repo mutex poisoned",
        )
    })?;
    let Some(active_repo) = active.repo.as_ref() else {
        return Err(no_active_repo_response());
    };
    if canonical != *active_repo {
        return Err(json_error_status(
            StatusCode::CONFLICT,
            &format!("repo not loaded/active: {}", requested.display()),
        ));
    }
    Ok(active_repo.clone())
}

fn require_ready_active(state: &AppState) -> Result<PathBuf, Response> {
    let active = state.active.lock().map_err(|_| {
        json_error_status(
            StatusCode::INTERNAL_SERVER_ERROR,
            "active repo mutex poisoned",
        )
    })?;
    let Some(repo) = active.repo.clone() else {
        return Err(no_active_repo_response());
    };
    if !active.ready {
        return Err(snapshot_not_ready_response(
            &repo,
            &active.phase,
            &format!("working snapshot is not ready (phase: {})", active.phase),
        ));
    }
    Ok(repo)
}

fn require_ready_repo(state: &AppState, requested: &Path) -> Result<PathBuf, Response> {
    let canonical = require_active_repo(state, requested)?;
    let active = state.active.lock().map_err(|_| {
        json_error_status(
            StatusCode::INTERNAL_SERVER_ERROR,
            "active repo mutex poisoned",
        )
    })?;
    if !active.ready {
        return Err(snapshot_not_ready_response(
            &canonical,
            &active.phase,
            &format!("working snapshot is not ready (phase: {})", active.phase),
        ));
    }
    Ok(canonical)
}

async fn handle_health(State(state): State<Arc<AppState>>) -> Response {
    let mut status = active_status_json(&state);
    if let Some(obj) = status.as_object_mut() {
        obj.insert("status".to_string(), json!("ok"));
    }
    json_ok(status.to_string())
}

async fn handle_delta(
    State(state): State<Arc<AppState>>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    let requested = match requested_repo_from_params(&state, &params) {
        Some(repo) => repo,
        None => return no_active_repo_response(),
    };
    let repo = match require_ready_repo(&state, &requested) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    if params.contains_key("base") || params.contains_key("head") {
        return json_err(anyhow::anyhow!(
            "`base`/`head` parameters are not supported; deltas always compare the working snapshot to current HEAD"
        ));
    }
    let version = delta_version_key(&state, &repo);
    let state_bg = state.clone();
    let repo_for_bg = repo.clone();
    let res = tokio::task::spawn_blocking(move || -> Result<String> {
        let mut delta = get_worktree_delta(&state_bg, &repo_for_bg)?;
        state_bg
            .index_cache
            .lock()
            .map_err(|_| anyhow::anyhow!("index cache poisoned"))?
            .materialize_delta_projections(&repo_for_bg, &mut delta)?;
        Ok(serde_json::to_string(&delta)?)
    })
    .await
    .map_err(|e| anyhow::anyhow!("task join error: {e}"))
    .and_then(|r| r);

    match res {
        Ok(body) => json_ok_with_version(body, &version),
        Err(e) => json_err(e),
    }
}

fn json_ok_with_version(body: String, version: &str) -> Response {
    let mut response = json_ok(body);
    if let Ok(value) = axum::http::HeaderValue::from_str(version) {
        response.headers_mut().insert("x-delta-version", value);
    }
    response
}

fn delta_version_key(state: &AppState, repo: &Path) -> String {
    let canonical = std::fs::canonicalize(repo).unwrap_or_else(|_| repo.to_path_buf());
    let head = state
        .active
        .lock()
        .ok()
        .and_then(|active| active.head_fingerprint.clone())
        .unwrap_or_default();
    let generation = state
        .index_cache
        .lock()
        .ok()
        .and_then(|cache| cache.working_generation(repo))
        .unwrap_or(0);
    format!("{}|{}|{}", canonical.to_string_lossy(), head, generation)
}

async fn handle_neighborhood(
    State(state): State<Arc<AppState>>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    let requested = match requested_repo_from_params(&state, &params) {
        Some(repo) => repo,
        None => return no_active_repo_response(),
    };
    let repo = match require_ready_repo(&state, &requested) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    if params.contains_key("base") || params.contains_key("head") {
        return json_err(anyhow::anyhow!(
            "`base`/`head` parameters are not supported; deltas always compare the working snapshot to current HEAD"
        ));
    }
    let Some(symbol_id) = params.get("symbol_id").cloned() else {
        return json_err(anyhow::anyhow!("missing symbol_id"));
    };
    let direction = params
        .get("direction")
        .cloned()
        .unwrap_or_else(|| "both".to_string());

    let res = tokio::task::spawn_blocking(move || -> Result<String> {
        let delta = get_worktree_delta(&state, &repo)?;
        let mut r = change_analysis::get_neighborhood(&delta, &repo, &symbol_id, &direction)?;
        if let Some(target) = r.target.as_mut() {
            state
                .index_cache
                .lock()
                .map_err(|_| anyhow::anyhow!("index cache poisoned"))?
                .materialize_symbol_projection(&repo, target)?;
        }
        Ok(serde_json::to_string(&r)?)
    })
    .await
    .map_err(|e| anyhow::anyhow!("task join error: {e}"))
    .and_then(|r| r);

    match res {
        Ok(body) => json_ok(body),
        Err(e) => json_err(e),
    }
}

async fn handle_symbol_detail(
    State(state): State<Arc<AppState>>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    let requested = match requested_repo_from_params(&state, &params) {
        Some(repo) => repo,
        None => return no_active_repo_response(),
    };
    let repo = match require_ready_repo(&state, &requested) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    if params.contains_key("base") || params.contains_key("head") {
        return json_err(anyhow::anyhow!(
            "`base`/`head` parameters are not supported; symbol detail always compares the working snapshot to current HEAD"
        ));
    }
    let Some(symbol_id) = params.get("symbol_id").cloned() else {
        return json_err(anyhow::anyhow!("missing symbol_id"));
    };
    let res = tokio::task::spawn_blocking(move || -> Result<String> {
        let delta = get_worktree_delta(&state, &repo)?;
        let mut symbol = change_analysis::find_symbol(&delta, &symbol_id)
            .ok_or_else(|| anyhow::anyhow!("symbol '{symbol_id}' not found in delta"))?
            .clone();
        state
            .index_cache
            .lock()
            .map_err(|_| anyhow::anyhow!("index cache poisoned"))?
            .materialize_symbol_projection(&repo, &mut symbol)?;
        Ok(serde_json::to_string(&symbol)?)
    })
    .await
    .map_err(|e| anyhow::anyhow!("task join error: {e}"))
    .and_then(|r| r);
    match res {
        Ok(body) => json_ok(body),
        Err(e) => json_err(e),
    }
}

async fn handle_file_lines(
    State(state): State<Arc<AppState>>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    let requested = match requested_repo_from_params(&state, &params) {
        Some(repo) => repo,
        None => return no_active_repo_response(),
    };
    let repo = match require_ready_repo(&state, &requested) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    let Some(file) = params.get("file").filter(|s| !s.is_empty()).cloned() else {
        return json_err(anyhow::anyhow!("missing file"));
    };
    let start: usize = match params.get("start").and_then(|s| s.parse().ok()) {
        Some(v) => v,
        None => return json_err(anyhow::anyhow!("missing or invalid start line")),
    };
    let end: usize = match params.get("end").and_then(|s| s.parse().ok()) {
        Some(v) => v,
        None => return json_err(anyhow::anyhow!("missing or invalid end line")),
    };
    let git_ref = params.get("ref").filter(|s| !s.is_empty()).cloned();
    let _ = refresh_head_identity(&state, &repo);

    let res = tokio::task::spawn_blocking(move || -> Result<String> {
        let classifier = code_analysis::FileClassifier::new(&repo);
        if classifier.is_agent_hidden(&file) {
            anyhow::bail!("path is hidden by .topoagentignore: {file}");
        }
        let lines = repo_git::read_file_lines(&repo, &file, start, end, git_ref.as_deref())?;
        Ok(serde_json::to_string(&json!({
            "file": file,
            "start": start.max(1),
            "lines": lines,
        }))?)
    })
    .await
    .map_err(|e| anyhow::anyhow!("task join error: {e}"))
    .and_then(|r| r);

    match res {
        Ok(body) => json_ok(body),
        Err(e) => json_err(e),
    }
}

async fn handle_files_tree(
    State(state): State<Arc<AppState>>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    let requested = match requested_repo_from_params(&state, &params) {
        Some(repo) => repo,
        None => return no_active_repo_response(),
    };
    let repo = match require_active_repo(&state, &requested) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    let path = params.get("path").cloned();
    let res = tokio::task::spawn_blocking(move || files::list_tree(&repo, path.as_deref()))
        .await
        .map_err(|e| anyhow::anyhow!("task join error: {e}"))
        .and_then(|r| r);
    match res {
        Ok(payload) => serialize_json(&payload),
        Err(e) => json_err(e),
    }
}

async fn handle_files_list(
    State(state): State<Arc<AppState>>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    let requested = match requested_repo_from_params(&state, &params) {
        Some(repo) => repo,
        None => return no_active_repo_response(),
    };
    let repo = match require_active_repo(&state, &requested) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    let generation = state
        .index_cache
        .lock()
        .ok()
        .and_then(|cache| cache.working_generation(&repo));
    let key = (repo.clone(), generation);
    if let Ok(cache) = state.file_list_cache.lock()
        && cache.key.as_ref() == Some(&key)
        && cache
            .fetched_at
            .is_some_and(|at| at.elapsed() < FILE_LIST_CACHE_TTL)
        && let Some(payload) = cache.payload.clone()
    {
        return serialize_json(&*payload);
    }

    let repo_for_list = repo.clone();
    let res = tokio::task::spawn_blocking(move || files::list_files(&repo_for_list))
        .await
        .map_err(|e| anyhow::anyhow!("task join error: {e}"))
        .and_then(|r| r);
    match res {
        Ok(payload) => {
            let payload = Arc::new(payload);
            if let Ok(mut cache) = state.file_list_cache.lock() {
                cache.key = Some(key);
                cache.fetched_at = Some(Instant::now());
                cache.payload = Some(payload.clone());
            }
            serialize_json(&*payload)
        }
        Err(e) => json_err(e),
    }
}

async fn handle_files_read(
    State(state): State<Arc<AppState>>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    let requested = match requested_repo_from_params(&state, &params) {
        Some(repo) => repo,
        None => return no_active_repo_response(),
    };
    let repo = match require_active_repo(&state, &requested) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    let Some(file) = params.get("file").filter(|s| !s.is_empty()).cloned() else {
        return json_err(anyhow::anyhow!("missing file"));
    };
    let res = tokio::task::spawn_blocking(move || files::read_file(&repo, &file))
        .await
        .map_err(|e| anyhow::anyhow!("task join error: {e}"))
        .and_then(|r| r);
    match res {
        Ok(payload) => serialize_json(&payload),
        Err(e) => json_err(e),
    }
}

#[derive(Debug, Deserialize)]
struct SearchFilesRequest {
    #[serde(default)]
    repo: Option<String>,
    query: String,
    #[serde(default)]
    case_sensitive: bool,
    #[serde(default)]
    whole_word: bool,
    #[serde(default)]
    regex: bool,
    #[serde(default)]
    include: Option<String>,
    #[serde(default)]
    exclude: Option<String>,
    #[serde(default)]
    max_matches: Option<usize>,
}

async fn handle_files_search(
    State(state): State<Arc<AppState>>,
    Json(body): Json<SearchFilesRequest>,
) -> Response {
    let requested = body
        .repo
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| active_repo_path(&state));
    let Some(requested) = requested else {
        return no_active_repo_response();
    };
    let repo = match require_active_repo(&state, &requested) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    let input = files::SearchInput {
        query: body.query,
        case_sensitive: body.case_sensitive,
        whole_word: body.whole_word,
        regex: body.regex,
        include: body.include,
        exclude: body.exclude,
        max_matches: body.max_matches,
    };
    let res = tokio::task::spawn_blocking(move || files::search_files(&repo, input))
        .await
        .map_err(|e| anyhow::anyhow!("task join error: {e}"))
        .and_then(|r| r);
    match res {
        Ok(payload) => serialize_json(&payload),
        Err(e) => json_err(e),
    }
}

#[derive(Debug, Deserialize)]
struct ReplaceFileTargetRequest {
    file: String,
    #[serde(default)]
    expected_hash: Option<String>,
    #[serde(default)]
    lines: Option<Vec<usize>>,
}

#[derive(Debug, Deserialize)]
struct ReplaceFilesRequest {
    #[serde(default)]
    repo: Option<String>,
    query: String,
    #[serde(default)]
    replacement: String,
    #[serde(default)]
    case_sensitive: bool,
    #[serde(default)]
    whole_word: bool,
    #[serde(default)]
    regex: bool,
    files: Vec<ReplaceFileTargetRequest>,
}

async fn handle_files_replace(
    State(state): State<Arc<AppState>>,
    Json(body): Json<ReplaceFilesRequest>,
) -> Response {
    let requested = body
        .repo
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| active_repo_path(&state));
    let Some(requested) = requested else {
        return no_active_repo_response();
    };
    let repo = match require_active_repo(&state, &requested) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    let input = files::ReplaceInput {
        query: body.query,
        replacement: body.replacement,
        case_sensitive: body.case_sensitive,
        whole_word: body.whole_word,
        regex: body.regex,
        files: body
            .files
            .into_iter()
            .map(|f| files::ReplaceFileTarget {
                file: f.file,
                expected_hash: f.expected_hash,
                lines: f.lines,
            })
            .collect(),
    };
    let res = tokio::task::spawn_blocking(move || files::replace_files(&repo, input))
        .await
        .map_err(|e| anyhow::anyhow!("task join error: {e}"))
        .and_then(|r| r);
    match res {
        Ok(payload) => serialize_json(&payload),
        Err(e) => json_err(e),
    }
}

#[derive(Debug, Deserialize)]
struct SaveFileRequest {
    #[serde(default)]
    repo: Option<String>,
    file: String,
    content: String,
    #[serde(default)]
    base_hash: Option<String>,
    #[serde(default)]
    base_mtime_ms: Option<u64>,
}

async fn handle_files_save(
    State(state): State<Arc<AppState>>,
    Json(req): Json<SaveFileRequest>,
) -> Response {
    let requested = req
        .repo
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| active_repo_path(&state));
    let Some(requested) = requested else {
        return no_active_repo_response();
    };
    let repo = match require_active_repo(&state, &requested) {
        Ok(r) => r,
        Err(resp) => return resp,
    };

    let repo_for_save = repo.clone();
    let file = req.file.clone();
    let content = req.content;
    let base_hash = req.base_hash;
    let base_mtime_ms = req.base_mtime_ms;
    let res = tokio::task::spawn_blocking(move || {
        files::save_file(files::SaveInput {
            repo: &repo_for_save,
            file: &file,
            content: &content,
            base_hash: base_hash.as_deref(),
            base_mtime_ms,
        })
    })
    .await
    .map_err(|e| anyhow::anyhow!("task join error: {e}"))
    .and_then(|r| r);

    match res {
        Ok(Ok(payload)) => {
            if let Ok(mut dirty) = state.agent.dirty_buffers().lock() {
                dirty.mark_clean(&repo, &payload.file);
            }
            state.lsp.clear_live_document(&repo, &payload.file);

            let repo_for_sync = repo.clone();
            let file_for_sync = payload.file.clone();
            let state_bg = state.clone();
            let _ = tokio::task::spawn_blocking(move || {
                if let Ok(mut cache) = state_bg.index_cache.lock() {
                    let _ = cache.sync_paths(&repo_for_sync, &[file_for_sync]);
                }
            })
            .await;
            if let Ok(mut cache) = state.latest_worktree_delta.lock() {
                cache.key = None;
                cache.delta = None;
            }
            let _ = state.events_tx.send(DeltaUpdatedPayload {
                repo: repo.to_string_lossy().to_string(),
            });
            serialize_json(&payload)
        }
        Ok(Err(conflict)) => (
            StatusCode::CONFLICT,
            [("Content-Type", "application/json")],
            json!({
                "error": conflict.message,
                "code": "conflict",
                "current_hash": conflict.current_hash,
                "current_mtime_ms": conflict.current_mtime_ms,
                "current_content": conflict.current_content,
            })
            .to_string(),
        )
            .into_response(),
        Err(e) => json_err(e),
    }
}

#[derive(Debug, Deserialize)]
struct EditorBufferRequest {
    #[serde(default)]
    repo: Option<String>,
    file: String,
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    dirty: bool,
}

async fn handle_editor_buffer(
    State(state): State<Arc<AppState>>,
    Json(req): Json<EditorBufferRequest>,
) -> Response {
    let requested = req
        .repo
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| active_repo_path(&state));
    let Some(requested) = requested else {
        return no_active_repo_response();
    };
    let repo = match require_active_repo(&state, &requested) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    let rel = match files::normalize_rel(&req.file) {
        Ok(rel) if !rel.is_empty() => rel,
        Ok(_) => return json_err(anyhow::anyhow!("missing file")),
        Err(e) => return json_err(e),
    };
    if code_analysis::FileClassifier::new(&repo).is_agent_hidden(&rel) {
        return json_err(anyhow::anyhow!("path is hidden by .topoagentignore: {rel}"));
    }

    match state.agent.dirty_buffers().lock() {
        Ok(mut dirty) => {
            if req.dirty {
                dirty.mark_dirty(&repo, &rel);
            } else {
                dirty.mark_clean(&repo, &rel);
            }
        }
        Err(_) => {
            return json_error_status(
                StatusCode::INTERNAL_SERVER_ERROR,
                "dirty buffer registry poisoned",
            );
        }
    }

    if req.dirty {
        if let Some(content) = req.content {
            state.lsp.update_document(&repo, &rel, content);
        }
    } else {
        state.lsp.clear_live_document(&repo, &rel);
    }

    serialize_json(&json!({ "file": rel, "dirty": req.dirty }))
}

async fn handle_events(
    State(state): State<Arc<AppState>>,
) -> Sse<impl tokio_stream::Stream<Item = std::result::Result<Event, Infallible>>> {
    let delta_stream =
        BroadcastStream::new(state.events_tx.subscribe()).filter_map(|msg| match msg {
            Ok(payload) => {
                let data = serde_json::to_string(&payload).unwrap_or_else(|_| "{}".to_string());
                Some(Ok(Event::default().event("delta_updated").data(data)))
            }
            Err(_) => None,
        });

    let agent_stream = BroadcastStream::new(state.agent.subscribe()).filter_map(|msg| match msg {
        Ok(ev) => {
            let data = serde_json::to_string(&ev).unwrap_or_else(|_| "{}".to_string());
            Some(Ok(Event::default().event("agent_event").data(data)))
        }
        Err(_) => None,
    });

    let progress_stream =
        BroadcastStream::new(state.progress_tx.subscribe()).filter_map(|msg| match msg {
            Ok(payload) => {
                let data = serde_json::to_string(&payload).unwrap_or_else(|_| "{}".to_string());
                Some(Ok(Event::default().event("index_progress").data(data)))
            }
            Err(_) => None,
        });

    let semantic_progress_stream =
        BroadcastStream::new(state.lsp.subscribe_status()).filter_map(|msg| match msg {
            Ok(ev) => {
                let payload = json!({
                    "repo": ev.repo,
                    "phase": match ev.state {
                        LspServerState::Stopped => "stopped",
                        LspServerState::Starting => "starting",
                        LspServerState::Idle => "idle",
                        LspServerState::Indexing => "indexing",
                        LspServerState::Ready => "ready",
                        LspServerState::Error => "error",
                    },
                    "pack_id": ev.pack_id,
                    "root": ev.root,
                    "current": 1,
                    "total": 1,
                    "elapsed_ms": 0,
                    "finished": ev.finished,
                    "state": ev.state,
                    "message": ev.message,
                    "error": ev.error,
                    "progress": ev.progress,
                });
                let data = serde_json::to_string(&payload).unwrap_or_else(|_| "{}".to_string());
                Some(Ok(Event::default().event("semantic_progress").data(data)))
            }
            Err(_) => None,
        });

    Sse::new(
        delta_stream
            .merge(agent_stream)
            .merge(progress_stream)
            .merge(semantic_progress_stream),
    )
    .keep_alive(KeepAlive::default())
}

#[derive(Debug, Deserialize)]
struct AgentPromptRequest {
    session_id: Option<String>,
    repo: Option<String>,
    model: Option<String>,
    model_provider_id: Option<String>,
    prompt: String,
    api_key: Option<String>,
    base_url: Option<String>,
    max_turns: Option<usize>,
    reasoning_effort: Option<String>,
    client_send_at_ms: Option<i64>,
    anchor: Option<agent::TaskAnchor>,
    surface: Option<String>,
    file: Option<String>,
    line_start: Option<usize>,
    line_end: Option<usize>,
    symbol: Option<String>,
}

impl AgentPromptRequest {
    fn task_anchor(&self) -> Option<agent::TaskAnchor> {
        if let Some(anchor) = &self.anchor {
            return Some(anchor.clone());
        }
        let clean = |value: &Option<String>| {
            value
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
        };
        let anchor = agent::TaskAnchor {
            surface: clean(&self.surface),
            file: clean(&self.file),
            line_start: self.line_start,
            line_end: self.line_end,
            symbol: clean(&self.symbol),
        };
        if anchor.surface.is_none()
            && anchor.file.is_none()
            && anchor.line_start.is_none()
            && anchor.line_end.is_none()
            && anchor.symbol.is_none()
        {
            None
        } else {
            Some(anchor)
        }
    }
}

#[derive(Debug, Default, Deserialize)]
struct SessionTargetRequest {
    session_id: Option<String>,
}

async fn handle_agent_state(
    State(state): State<Arc<AppState>>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    let target_id = params
        .get("session_id")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty());
    let (session, sessions) = if let Some(id) = target_id {
        let snap = state.agent.snapshot(Some(id));
        let list = snap.iter().cloned().collect::<Vec<_>>();
        (snap, list)
    } else {
        let list = state.agent.snapshots();
        let active = list.first().cloned();
        (active, list)
    };
    let running_session_ids = state.agent.running_session_ids();
    serialize_json(&json!({
        "session": session,
        "sessions": sessions,
        "running_session_ids": running_session_ids,
    }))
}

async fn handle_agent_prompt(
    State(state): State<Arc<AppState>>,
    Json(req): Json<AgentPromptRequest>,
) -> Response {
    let requested = match req.repo.as_deref().filter(|s| !s.is_empty()) {
        Some(repo) => PathBuf::from(repo),
        None => match active_repo_path(&state) {
            Some(repo) => repo,
            None => return no_active_repo_response(),
        },
    };
    let repo = match require_ready_repo(&state, &requested) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    let model = req.model.as_deref().unwrap_or("").to_string();
    let anchor = req.task_anchor();

    let config = agent::AgentConfig {
        repo,
        model,
        model_provider_id: req.model_provider_id,
        api_key: req.api_key,
        base_url: req.base_url,
        max_turns: req.max_turns,
        reasoning_effort: req.reasoning_effort,
        client_send_at_ms: req.client_send_at_ms,
    };

    match state
        .agent
        .start_prompt_with_anchor(req.session_id, config, req.prompt, anchor)
    {
        Ok(snap) => serialize_json(&json!({ "session": snap })),
        Err(e) => json_err(e),
    }
}

fn parse_optional_session_id(body: &axum::body::Bytes) -> Option<String> {
    if body.is_empty() {
        return None;
    }
    let parsed = serde_json::from_slice::<SessionTargetRequest>(body).ok()?;
    parsed
        .session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

async fn handle_agent_stop(
    State(state): State<Arc<AppState>>,
    body: axum::body::Bytes,
) -> Response {
    if let Err(resp) = require_ready_active(&state) {
        return resp;
    }
    let session_id = parse_optional_session_id(&body);
    let stopped = match session_id.as_deref() {
        Some(id) => state.agent.stop(id),
        None => state.agent.stop_all() > 0,
    };
    json_ok(json!({ "stopped": stopped, "session_id": session_id }).to_string())
}

async fn handle_agent_reset(
    State(state): State<Arc<AppState>>,
    body: axum::body::Bytes,
) -> Response {
    if let Err(resp) = require_ready_active(&state) {
        return resp;
    }
    let session_id = parse_optional_session_id(&body);
    match session_id.as_deref() {
        Some(id) => state.agent.close_session(id),
        None => state.agent.reset(),
    }
    json_ok(json!({ "reset": true, "session_id": session_id }).to_string())
}

#[derive(Debug, Deserialize)]
struct SessionsQuery {
    repo: Option<String>,
}

async fn handle_agent_sessions_list(
    State(state): State<Arc<AppState>>,
    Query(q): Query<SessionsQuery>,
) -> Response {
    let repo = match q.repo.as_deref().filter(|s| !s.is_empty()) {
        Some(repo) => PathBuf::from(repo),
        None => match active_repo_path(&state) {
            Some(repo) => repo,
            None => return no_active_repo_response(),
        },
    };
    match state.agent.list_sessions(&repo) {
        Ok(sessions) => serialize_json(&json!({ "sessions": sessions })),
        Err(e) => json_err(e),
    }
}

async fn handle_agent_session_load(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if let Err(resp) = require_ready_active(&state) {
        return resp;
    }
    match state.agent.load_session(&id) {
        Ok(snap) => serialize_json(&json!({ "session": snap })),
        Err(e) => json_err(e),
    }
}

async fn handle_agent_session_delete(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if let Err(resp) = require_ready_active(&state) {
        return resp;
    }
    match state.agent.delete_session(&id) {
        Ok(deleted) => json_ok(json!({ "deleted": deleted, "session_id": id }).to_string()),
        Err(e) => json_err(e),
    }
}

#[derive(Debug, Deserialize)]
struct ResolveSessionRequest {
    resolved: Option<bool>,
}

#[derive(Debug, Deserialize)]
struct UpdateSessionRequest {
    resolved: Option<bool>,
}

fn parse_resolved_flag(body: &axum::body::Bytes, default: bool) -> bool {
    if body.is_empty() {
        return default;
    }
    serde_json::from_slice::<ResolveSessionRequest>(body)
        .ok()
        .and_then(|req| req.resolved)
        .unwrap_or(default)
}

async fn handle_agent_session_resolve(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
    body: axum::body::Bytes,
) -> Response {
    if let Err(resp) = require_ready_active(&state) {
        return resp;
    }
    let resolved = parse_resolved_flag(&body, true);
    match state.agent.set_session_resolved(&id, resolved) {
        Ok(resolved_at) => json_ok(
            json!({
                "session_id": id,
                "resolved": resolved,
                "resolved_at": resolved_at,
            })
            .to_string(),
        ),
        Err(e) => json_err(e),
    }
}

async fn handle_agent_session_unresolve(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if let Err(resp) = require_ready_active(&state) {
        return resp;
    }
    match state.agent.set_session_resolved(&id, false) {
        Ok(resolved_at) => json_ok(
            json!({
                "session_id": id,
                "resolved": false,
                "resolved_at": resolved_at,
            })
            .to_string(),
        ),
        Err(e) => json_err(e),
    }
}

async fn handle_agent_session_unanchor(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if let Err(resp) = require_ready_active(&state) {
        return resp;
    }
    match state.agent.clear_session_anchor(&id) {
        Ok(()) => json_ok(
            json!({
                "session_id": id,
                "unanchored": true,
            })
            .to_string(),
        ),
        Err(e) => json_err(e),
    }
}

async fn handle_agent_session_update(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<UpdateSessionRequest>,
) -> Response {
    if let Err(resp) = require_ready_active(&state) {
        return resp;
    }
    let Some(resolved) = req.resolved else {
        return json_err(anyhow::anyhow!(
            "no supported session update field provided"
        ));
    };
    match state.agent.set_session_resolved(&id, resolved) {
        Ok(resolved_at) => json_ok(
            json!({
                "session_id": id,
                "resolved": resolved,
                "resolved_at": resolved_at,
            })
            .to_string(),
        ),
        Err(e) => json_err(e),
    }
}

async fn handle_agent_settings_get(State(state): State<Arc<AppState>>) -> Response {
    let summary_model = state
        .agent
        .store()
        .and_then(|s| s.get_setting(agent::store::SETTING_SUMMARY_MODEL).ok())
        .flatten();
    json_ok(json!({ "summary_model": summary_model }).to_string())
}

#[derive(Debug, Deserialize)]
struct UpdateAgentSettingsRequest {
    summary_model: Option<String>,
}

async fn handle_agent_settings_put(
    State(state): State<Arc<AppState>>,
    Json(req): Json<UpdateAgentSettingsRequest>,
) -> Response {
    let Some(store) = state.agent.store() else {
        return json_err(anyhow::anyhow!("agent store is not available"));
    };
    if let Err(e) = store.set_setting(
        agent::store::SETTING_SUMMARY_MODEL,
        req.summary_model.as_deref(),
    ) {
        return json_err(e);
    }
    let summary_model = store
        .get_setting(agent::store::SETTING_SUMMARY_MODEL)
        .ok()
        .flatten();
    json_ok(json!({ "summary_model": summary_model }).to_string())
}

fn validate_recent_models_scenario(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 64
        || !trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return Err(anyhow::anyhow!("invalid model selection scenario"));
    }
    Ok(trimmed.to_string())
}

#[derive(Debug, Deserialize)]
struct RecentModelsQuery {
    scenario: String,
}

async fn handle_agent_recent_models_get(
    State(state): State<Arc<AppState>>,
    Query(query): Query<RecentModelsQuery>,
) -> Response {
    let scenario = match validate_recent_models_scenario(&query.scenario) {
        Ok(s) => s,
        Err(e) => return json_err(e),
    };
    let models = state
        .agent
        .store()
        .and_then(|s| s.get_recent_models(&scenario).ok())
        .unwrap_or_default();
    json_ok(json!({ "scenario": scenario, "models": models }).to_string())
}

#[derive(Debug, Deserialize)]
struct RecordRecentModelRequest {
    scenario: String,
    model: String,
}

async fn handle_agent_recent_models_post(
    State(state): State<Arc<AppState>>,
    Json(req): Json<RecordRecentModelRequest>,
) -> Response {
    let scenario = match validate_recent_models_scenario(&req.scenario) {
        Ok(s) => s,
        Err(e) => return json_err(e),
    };
    let Some(store) = state.agent.store() else {
        return json_err(anyhow::anyhow!("agent store is not available"));
    };
    match store.record_recent_model(&scenario, &req.model) {
        Ok(models) => json_ok(json!({ "scenario": scenario, "models": models }).to_string()),
        Err(e) => json_err(e),
    }
}

async fn handle_agent_model_providers_list(State(state): State<Arc<AppState>>) -> Response {
    let Some(store) = state.agent.store() else {
        return json_ok(
            json!({
                "model_providers": [],
                "env_fallback_available": agent::store::env_openrouter_key_available(),
            })
            .to_string(),
        );
    };
    match store.list_model_providers() {
        Ok(model_providers) => json_ok(
            json!({
                "model_providers": model_providers,
                "env_fallback_available": agent::store::env_openrouter_key_available(),
            })
            .to_string(),
        ),
        Err(e) => json_err(e),
    }
}

async fn handle_agent_model_providers_upsert(
    State(state): State<Arc<AppState>>,
    Json(input): Json<agent::UpsertModelProviderInput>,
) -> Response {
    let Some(store) = state.agent.store() else {
        return json_err(anyhow::anyhow!("persistent store unavailable"));
    };
    match store.upsert_model_provider(input) {
        Ok(model_provider) => {
            if let Ok(mut cache) = state.model_cache.lock() {
                cache.clear();
            }
            json_ok(json!({ "model_provider": model_provider }).to_string())
        }
        Err(e) => json_err(e),
    }
}

async fn handle_agent_model_providers_activate(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let Some(store) = state.agent.store() else {
        return json_err(anyhow::anyhow!("persistent store unavailable"));
    };
    match store.activate_model_provider(&id) {
        Ok(model_provider) => json_ok(json!({ "model_provider": model_provider }).to_string()),
        Err(e) => json_err(e),
    }
}

async fn handle_agent_model_providers_delete(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let Some(store) = state.agent.store() else {
        return json_err(anyhow::anyhow!("persistent store unavailable"));
    };
    match store.delete_model_provider(&id) {
        Ok(deleted) => json_ok(json!({ "deleted": deleted }).to_string()),
        Err(e) => json_err(e),
    }
}

async fn handle_agent_model_providers_deactivate(State(state): State<Arc<AppState>>) -> Response {
    let Some(store) = state.agent.store() else {
        return json_err(anyhow::anyhow!("persistent store unavailable"));
    };
    match store.deactivate_model_providers() {
        Ok(()) => {
            if let Ok(mut cache) = state.model_cache.lock() {
                cache.clear();
            }
            json_ok(json!({ "deactivated": true }).to_string())
        }
        Err(e) => json_err(e),
    }
}

async fn handle_agent_search_providers_list(State(state): State<Arc<AppState>>) -> Response {
    let Some(store) = state.agent.store() else {
        return json_ok(json!({ "search_providers": [] }).to_string());
    };
    match store.list_search_providers() {
        Ok(search_providers) => {
            json_ok(json!({ "search_providers": search_providers }).to_string())
        }
        Err(e) => json_err(e),
    }
}

async fn handle_agent_search_providers_upsert(
    State(state): State<Arc<AppState>>,
    Json(input): Json<agent::UpsertSearchProviderInput>,
) -> Response {
    let Some(store) = state.agent.store() else {
        return json_err(anyhow::anyhow!("persistent auth store unavailable"));
    };
    match store.upsert_search_provider(input) {
        Ok(search_provider) => json_ok(json!({ "search_provider": search_provider }).to_string()),
        Err(e) => json_err(e),
    }
}

async fn handle_agent_search_providers_activate(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let Some(store) = state.agent.store() else {
        return json_err(anyhow::anyhow!("persistent auth store unavailable"));
    };
    match store.activate_search_provider(&id) {
        Ok(search_provider) => json_ok(json!({ "search_provider": search_provider }).to_string()),
        Err(e) => json_err(e),
    }
}

async fn handle_agent_search_providers_deactivate(State(state): State<Arc<AppState>>) -> Response {
    let Some(store) = state.agent.store() else {
        return json_err(anyhow::anyhow!("persistent auth store unavailable"));
    };
    match store.deactivate_search_providers() {
        Ok(()) => json_ok(json!({ "deactivated": true }).to_string()),
        Err(e) => json_err(e),
    }
}

async fn handle_agent_search_providers_delete(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let Some(store) = state.agent.store() else {
        return json_err(anyhow::anyhow!("persistent auth store unavailable"));
    };
    match store.delete_search_provider(&id) {
        Ok(deleted) => json_ok(json!({ "deleted": deleted }).to_string()),
        Err(e) => json_err(e),
    }
}

#[derive(Debug, Deserialize)]
struct AgentModelsQuery {
    model_provider_id: Option<String>,
    search_provider_id: Option<String>,
    refresh: Option<bool>,
}

async fn handle_agent_models(
    State(state): State<Arc<AppState>>,
    Query(query): Query<AgentModelsQuery>,
) -> Response {
    let (resolved_provider, base_url, api_key) = match state.agent.store() {
        Some(store) => {
            let resolved = if let Some(sid) = query
                .search_provider_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                store.resolve_search_catalog_auth(sid)
            } else {
                store.resolve_catalog_auth(query.model_provider_id.as_deref())
            };
            match resolved {
                Ok(v) => v,
                Err(e) => return json_err(e),
            }
        }
        None => (
            "openrouter".to_string(),
            agent::store::DEFAULT_OPENROUTER_BASE_URL.to_string(),
            std::env::var("OPENROUTER_API_KEY")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
        ),
    };

    let provider_kind = match agent::provider::ProviderKind::from_str(&resolved_provider) {
        Ok(k) => k,
        Err(e) => return json_err(e),
    };

    let cache_key = (provider_kind.as_str().to_string(), base_url.clone());
    let force_refresh = query.refresh.unwrap_or(false);

    if !force_refresh
        && let Ok(cache) = state.model_cache.lock()
        && let Some(entry) = cache.get(&cache_key)
        && entry.fetched_at.elapsed() < MODEL_CACHE_TTL
    {
        return json_ok(
            json!({
                "provider": provider_kind.as_str(),
                "models": entry.models,
                "cached": true,
            })
            .to_string(),
        );
    }

    let models = match agent::provider::fetch_models(
        provider_kind,
        state.agent.http_client(),
        &base_url,
        api_key.as_deref(),
    )
    .await
    {
        Ok(m) => m,
        Err(e) => return json_err(e),
    };

    if let Ok(mut cache) = state.model_cache.lock() {
        cache.insert(
            cache_key,
            ModelCacheEntry {
                fetched_at: Instant::now(),
                models: models.clone(),
            },
        );
    }

    json_ok(
        json!({
            "provider": provider_kind.as_str(),
            "models": models,
            "cached": false,
        })
        .to_string(),
    )
}

fn normalize_pack_id(value: &str) -> Option<&'static str> {
    match value.trim().to_ascii_lowercase().as_str() {
        "typescript" | "ts" | "tsx" | "javascript" | "jsx" | "js" | "mjs" | "cjs" => {
            Some("typescript")
        }
        "rust" | "rs" => Some("rust"),
        "go" | "golang" => Some("go"),
        _ => None,
    }
}

fn refresh_lsp_for_active(state: &Arc<AppState>) {
    let repo = match state.active.lock() {
        Ok(active) => active.repo.clone(),
        Err(_) => return,
    };
    if let Some(repo) = repo {
        state.lsp.refresh_repo(&repo);
    }
}

async fn handle_language_packs_list(
    State(state): State<Arc<AppState>>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    let repo = requested_repo_from_params(&state, &params);
    let Ok(registry) = state.language_packs.lock() else {
        return json_err(anyhow::anyhow!("language server registry poisoned"));
    };
    serialize_json(&registry.list(repo.as_deref()))
}

#[derive(Debug, Deserialize)]
struct ConfigureLanguagePacksRequest {
    languages: Vec<String>,
}

async fn handle_language_packs_configure(
    State(state): State<Arc<AppState>>,
    Json(req): Json<ConfigureLanguagePacksRequest>,
) -> Response {
    let selected: Vec<String> = req
        .languages
        .iter()
        .filter_map(|value| normalize_pack_id(value).map(str::to_string))
        .collect();
    let state_c = state.clone();
    let res =
        tokio::task::spawn_blocking(move || -> Result<analysis_cache::LanguagePacksResponse> {
            let mut registry = state_c
                .language_packs
                .lock()
                .map_err(|_| anyhow::anyhow!("language server registry poisoned"))?;
            registry.configure(&selected)
        })
        .await;
    match res {
        Ok(Ok(response)) => {
            if let Ok(mut cache) = state.latest_worktree_delta.lock() {
                cache.key = None;
                cache.delta = None;
            }
            refresh_lsp_for_active(&state);
            serialize_json(&response)
        }
        Ok(Err(e)) => json_err(e),
        Err(e) => json_err(anyhow::anyhow!("task join error: {e}")),
    }
}

async fn handle_language_pack_install(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let Some(id) = normalize_pack_id(&id) else {
        return json_error_status(StatusCode::NOT_FOUND, "unknown language server");
    };
    let state_c = state.clone();
    let res = tokio::task::spawn_blocking(move || -> Result<analysis_cache::LanguagePackInfo> {
        let mut registry = state_c
            .language_packs
            .lock()
            .map_err(|_| anyhow::anyhow!("language server registry poisoned"))?;
        registry.install(id)
    })
    .await;
    match res {
        Ok(Ok(info)) => {
            if let Ok(mut cache) = state.latest_worktree_delta.lock() {
                cache.key = None;
                cache.delta = None;
            }
            refresh_lsp_for_active(&state);
            serialize_json(&info)
        }
        Ok(Err(e)) => json_err(e),
        Err(e) => json_err(anyhow::anyhow!("task join error: {e}")),
    }
}

async fn handle_language_pack_remove(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let Some(id) = normalize_pack_id(&id) else {
        return json_error_status(StatusCode::NOT_FOUND, "unknown language server");
    };
    let state_c = state.clone();
    let res = tokio::task::spawn_blocking(move || -> Result<analysis_cache::LanguagePackInfo> {
        let mut registry = state_c
            .language_packs
            .lock()
            .map_err(|_| anyhow::anyhow!("language server registry poisoned"))?;
        registry.remove(id)
    })
    .await;
    match res {
        Ok(Ok(info)) => {
            if let Ok(mut cache) = state.latest_worktree_delta.lock() {
                cache.key = None;
                cache.delta = None;
            }
            refresh_lsp_for_active(&state);
            serialize_json(&info)
        }
        Ok(Err(e)) => json_err(e),
        Err(e) => json_err(anyhow::anyhow!("task join error: {e}")),
    }
}

async fn handle_semantic_status(
    State(state): State<Arc<AppState>>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    let repo = requested_repo_from_params(&state, &params);
    let targets = state.lsp.status(repo.as_deref());
    let packs = state
        .language_packs
        .lock()
        .map(|registry| registry.list(repo.as_deref()))
        .ok();
    serialize_json(&json!({
        "repo": repo.as_ref().map(|p| p.to_string_lossy().to_string()),
        "targets": targets,
        "packs": packs.as_ref().map(|p| p.packs.clone()).unwrap_or_default(),
        "needs_setup": packs.as_ref().map(|p| p.needs_setup).unwrap_or(false),
        "data_dir": packs.as_ref().map(|p| p.data_dir.clone()).unwrap_or_default(),
    }))
}

async fn handle_semantic_position(
    State(state): State<Arc<AppState>>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    let requested = match requested_repo_from_params(&state, &params) {
        Some(repo) => repo,
        None => return no_active_repo_response(),
    };
    let repo = match require_ready_repo(&state, &requested) {
        Ok(repo) => repo,
        Err(resp) => return resp,
    };
    let Some(file) = params.get("file").filter(|s| !s.is_empty()).cloned() else {
        return json_err(anyhow::anyhow!("missing file"));
    };
    let line: usize = match params.get("line").and_then(|s| s.parse().ok()) {
        Some(line) if line > 0 => line,
        _ => return json_err(anyhow::anyhow!("missing or invalid 1-based line")),
    };
    let column: usize = params
        .get("column")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);

    let timeout = std::env::var("TOPO_CODE_LSP_POSITION_TIMEOUT_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .map(Duration::from_millis)
        .unwrap_or(Duration::from_millis(1_500));
    let (result, utf8_positions) = state
        .lsp
        .position_with_encoding(&repo, &file, line, column, timeout)
        .await;
    let repo_c = repo.clone();
    let mapped = tokio::task::spawn_blocking(move || -> Result<serde_json::Value> {
        let cache = state
            .index_cache
            .lock()
            .map_err(|_| anyhow::anyhow!("index cache poisoned"))?;
        let index = cache
            .get_cached_index(&repo_c)
            .ok_or_else(|| anyhow::anyhow!("working snapshot index is not ready"))?;
        Ok(map_position_result_with_index(
            &repo_c,
            &file,
            line,
            column,
            result,
            utf8_positions,
            index,
        ))
    })
    .await
    .map_err(|e| anyhow::anyhow!("task join error: {e}"))
    .and_then(|r| r);
    match mapped {
        Ok(value) => serialize_json(&value),
        Err(e) => json_err(e),
    }
}

#[derive(Debug, Deserialize, Default)]
struct GitRepoRequest {
    repo: Option<String>,
}

#[derive(Debug, Deserialize)]
struct GitStageRequest {
    repo: Option<String>,
    files: Vec<String>,
    staged: bool,
}

#[derive(Debug, Deserialize)]
struct GitCommitRequest {
    repo: Option<String>,
    message: String,
}

#[derive(Debug, Deserialize)]
struct GitSwitchRequest {
    repo: Option<String>,
    branch: String,
}

#[derive(Debug, Deserialize)]
struct GitPullBranchRequest {
    repo: Option<String>,
    remote: String,
    branch: String,
}

fn git_repo_from_request(state: &AppState, requested: Option<&str>) -> Result<PathBuf, Response> {
    let requested = requested
        .map(str::trim)
        .filter(|repo| !repo.is_empty())
        .map(PathBuf::from)
        .or_else(|| active_repo_path(state));
    let Some(requested) = requested else {
        return Err(no_active_repo_response());
    };
    require_active_repo(state, &requested)
}

fn git_origin_allowed(headers: &HeaderMap) -> bool {
    console::is_allowed_origin(headers)
}

fn forbidden_git_origin_response() -> Response {
    json_error_status(StatusCode::FORBIDDEN, "origin not allowed for git endpoint")
}

fn invalidate_after_git_mutation(state: &AppState, repo: &Path) {
    if let Ok(mut cache) = state.latest_worktree_delta.lock() {
        cache.key = None;
        cache.delta = None;
    }
    if let Ok(mut cache) = state.file_list_cache.lock() {
        cache.key = None;
        cache.payload = None;
        cache.fetched_at = None;
    }
    let changed = refresh_head_identity(state, repo).unwrap_or(false);
    if changed {
        return;
    }
    let is_active_ready = state
        .active
        .lock()
        .map(|active| active.repo.as_deref() == Some(repo) && active.ready)
        .unwrap_or(false);
    if is_active_ready {
        let _ = state.events_tx.send(DeltaUpdatedPayload {
            repo: repo.to_string_lossy().to_string(),
        });
    }
}

async fn handle_git_status(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    if !git_origin_allowed(&headers) {
        return forbidden_git_origin_response();
    }
    let requested = params.get("repo").map(String::as_str);
    let repo = match git_repo_from_request(&state, requested) {
        Ok(repo) => repo,
        Err(response) => return response,
    };
    match tokio::task::spawn_blocking(move || repo_git::git_status_files(&repo)).await {
        Ok(Ok(files)) => serialize_json(&json!({ "files": files })),
        Ok(Err(err)) => json_err(err),
        Err(err) => json_err(anyhow::anyhow!("git status task failed: {err}")),
    }
}

async fn handle_git_info(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    if !git_origin_allowed(&headers) {
        return forbidden_git_origin_response();
    }
    let requested = params.get("repo").map(String::as_str);
    let repo = match git_repo_from_request(&state, requested) {
        Ok(repo) => repo,
        Err(response) => return response,
    };
    match tokio::task::spawn_blocking(move || repo_git::branch_info(&repo)).await {
        Ok(Ok(info)) => serialize_json(&info),
        Ok(Err(err)) => json_err(err),
        Err(err) => json_err(anyhow::anyhow!("git info task failed: {err}")),
    }
}

async fn handle_git_branches(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    if !git_origin_allowed(&headers) {
        return forbidden_git_origin_response();
    }
    let requested = params.get("repo").map(String::as_str);
    let repo = match git_repo_from_request(&state, requested) {
        Ok(repo) => repo,
        Err(response) => return response,
    };
    match tokio::task::spawn_blocking(move || repo_git::list_branches(&repo)).await {
        Ok(Ok(branches)) => serialize_json(&branches),
        Ok(Err(err)) => json_err(err),
        Err(err) => json_err(anyhow::anyhow!("git branches task failed: {err}")),
    }
}

async fn handle_git_stage(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<GitStageRequest>,
) -> Response {
    if !git_origin_allowed(&headers) {
        return forbidden_git_origin_response();
    }
    let repo = match git_repo_from_request(&state, req.repo.as_deref()) {
        Ok(repo) => repo,
        Err(response) => return response,
    };
    let _guard = state.git_lock.lock().await;
    let files = req.files;
    let staged = req.staged;
    let result =
        tokio::task::spawn_blocking(move || repo_git::stage_paths(&repo, &files, staged)).await;
    match result {
        Ok(Ok(files)) => serialize_json(&json!({ "files": files })),
        Ok(Err(err)) => json_err(err),
        Err(err) => json_err(anyhow::anyhow!("git stage task failed: {err}")),
    }
}

async fn run_git_single_operation(
    state: Arc<AppState>,
    repo: PathBuf,
    operation: impl FnOnce(&Path) -> Result<String> + Send + 'static,
) -> Response {
    let _guard = state.git_lock.lock().await;
    let repo_for_task = repo.clone();
    let result = tokio::task::spawn_blocking(move || operation(&repo_for_task)).await;
    match result {
        Ok(Ok(output)) => {
            invalidate_after_git_mutation(&state, &repo);
            json_ok(json!({ "ok": true, "output": output }).to_string())
        }
        Ok(Err(err)) => json_err(err),
        Err(err) => json_err(anyhow::anyhow!("git operation task failed: {err}")),
    }
}

async fn handle_git_stash(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<GitRepoRequest>,
) -> Response {
    if !git_origin_allowed(&headers) {
        return forbidden_git_origin_response();
    }
    let repo = match git_repo_from_request(&state, req.repo.as_deref()) {
        Ok(repo) => repo,
        Err(response) => return response,
    };
    run_git_single_operation(state, repo, repo_git::stash_push).await
}

async fn handle_git_stash_apply(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<GitRepoRequest>,
) -> Response {
    if !git_origin_allowed(&headers) {
        return forbidden_git_origin_response();
    }
    let repo = match git_repo_from_request(&state, req.repo.as_deref()) {
        Ok(repo) => repo,
        Err(response) => return response,
    };
    run_git_single_operation(state, repo, repo_git::stash_apply).await
}

async fn handle_git_commit(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<GitCommitRequest>,
) -> Response {
    if !git_origin_allowed(&headers) {
        return forbidden_git_origin_response();
    }
    let repo = match git_repo_from_request(&state, req.repo.as_deref()) {
        Ok(repo) => repo,
        Err(response) => return response,
    };
    let message = req.message;
    run_git_single_operation(state, repo, move |repo| repo_git::commit(repo, &message)).await
}

async fn handle_git_switch(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<GitSwitchRequest>,
) -> Response {
    if !git_origin_allowed(&headers) {
        return forbidden_git_origin_response();
    }
    let repo = match git_repo_from_request(&state, req.repo.as_deref()) {
        Ok(repo) => repo,
        Err(response) => return response,
    };
    let branch = req.branch;
    run_git_single_operation(state, repo, move |repo| {
        repo_git::switch_branch(repo, &branch)
    })
    .await
}

async fn start_git_command_session(
    state: Arc<AppState>,
    repo: PathBuf,
    args: Vec<String>,
    title: String,
) -> Response {
    let console = Arc::clone(&state.console);
    let state_for_exit = Arc::clone(&state);
    let repo_for_exit = repo.clone();
    let result = tokio::task::spawn_blocking(move || {
        let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
        let on_exit: Option<Box<dyn FnOnce() + Send>> = Some(Box::new(move || {
            invalidate_after_git_mutation(&state_for_exit, &repo_for_exit);
        }));
        console.create_command_session(&repo, "git", &arg_refs, &title, on_exit)
    })
    .await;
    match result {
        Ok(Ok(created)) => (StatusCode::CREATED, Json(created)).into_response(),
        Ok(Err(err)) => json_err(err),
        Err(err) => json_err(anyhow::anyhow!("git command task failed: {err}")),
    }
}

async fn handle_git_fetch(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<GitRepoRequest>,
) -> Response {
    if !git_origin_allowed(&headers) {
        return forbidden_git_origin_response();
    }
    let repo = match git_repo_from_request(&state, req.repo.as_deref()) {
        Ok(repo) => repo,
        Err(response) => return response,
    };
    start_git_command_session(
        state,
        repo,
        vec!["fetch".to_string(), "--prune".to_string()],
        "git fetch".to_string(),
    )
    .await
}

async fn handle_git_pull(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<GitRepoRequest>,
) -> Response {
    if !git_origin_allowed(&headers) {
        return forbidden_git_origin_response();
    }
    let repo = match git_repo_from_request(&state, req.repo.as_deref()) {
        Ok(repo) => repo,
        Err(response) => return response,
    };
    let repo_for_preflight = repo.clone();
    let preflight =
        tokio::task::spawn_blocking(move || repo_git::pull_preflight(&repo_for_preflight)).await;
    match preflight {
        Ok(Ok(_upstream)) => {
            start_git_command_session(
                state,
                repo,
                vec!["pull".to_string()],
                "git pull".to_string(),
            )
            .await
        }
        Ok(Err(err)) => json_err(err),
        Err(err) => json_err(anyhow::anyhow!("git pull preflight task failed: {err}")),
    }
}

async fn handle_git_pull_branch(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<GitPullBranchRequest>,
) -> Response {
    if !git_origin_allowed(&headers) {
        return forbidden_git_origin_response();
    }
    let repo = match git_repo_from_request(&state, req.repo.as_deref()) {
        Ok(repo) => repo,
        Err(response) => return response,
    };
    let remote = req.remote;
    let branch = req.branch;
    let repo_for_preflight = repo.clone();
    let remote_for_preflight = remote.clone();
    let branch_for_preflight = branch.clone();
    let preflight = tokio::task::spawn_blocking(move || {
        repo_git::pull_branch_preflight(
            &repo_for_preflight,
            &remote_for_preflight,
            &branch_for_preflight,
        )
    })
    .await;
    match preflight {
        Ok(Ok((remote, branch))) => {
            let title = format!("git pull {remote} {branch}");
            start_git_command_session(state, repo, vec!["pull".to_string(), remote, branch], title)
                .await
        }
        Ok(Err(err)) => json_err(err),
        Err(err) => json_err(anyhow::anyhow!(
            "git pull branch preflight task failed: {err}"
        )),
    }
}

async fn handle_git_push(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<GitRepoRequest>,
) -> Response {
    if !git_origin_allowed(&headers) {
        return forbidden_git_origin_response();
    }
    let repo = match git_repo_from_request(&state, req.repo.as_deref()) {
        Ok(repo) => repo,
        Err(response) => return response,
    };
    start_git_command_session(
        state,
        repo,
        vec!["push".to_string()],
        "git push".to_string(),
    )
    .await
}

#[derive(Debug, Deserialize)]
struct DeleteMappedRepoQuery {
    repo_key: String,
}

async fn handle_index_repos_list(State(state): State<Arc<AppState>>) -> Response {
    let Ok(cache) = state.index_cache.lock() else {
        return json_err(anyhow::anyhow!("index cache poisoned"));
    };
    match cache.list_disk_repos() {
        Ok(repos) => json_ok(json!({ "repos": repos }).to_string()),
        Err(e) => json_err(e),
    }
}

async fn handle_index_repos_delete(
    State(state): State<Arc<AppState>>,
    Query(query): Query<DeleteMappedRepoQuery>,
) -> Response {
    let repo_key = query.repo_key.trim();
    if repo_key.is_empty() {
        return json_err(anyhow::anyhow!("repo_key must not be empty"));
    }
    let Ok(mut cache) = state.index_cache.lock() else {
        return json_err(anyhow::anyhow!("index cache poisoned"));
    };
    if let Err(e) = cache.delete_repo_by_key(repo_key) {
        return json_err(e);
    }
    drop(cache);

    if let Ok(mut dcache) = state.latest_worktree_delta.lock()
        && let Some((cached_repo, _, _)) = &dcache.key
    {
        let canonical = std::fs::canonicalize(cached_repo).unwrap_or_else(|_| cached_repo.clone());
        if canonical.to_string_lossy().as_ref() == repo_key
            || cached_repo.to_string_lossy().as_ref() == repo_key
        {
            dcache.key = None;
            dcache.delta = None;
        }
    }

    json_ok(json!({ "deleted": true, "repo_key": repo_key }).to_string())
}

#[derive(Debug, Deserialize, Default)]
struct CreateConsoleSessionRequest {
    repo: Option<String>,
    cols: Option<u16>,
    rows: Option<u16>,
}

#[derive(Debug, Deserialize)]
struct ConsoleWsQuery {
    token: Option<String>,
}

fn forbidden_origin_response() -> Response {
    (
        StatusCode::FORBIDDEN,
        Json(json!({ "error": "origin not allowed for console endpoint" })),
    )
        .into_response()
}

async fn handle_console_sessions_list(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    if !console::is_allowed_origin(&headers) {
        return forbidden_origin_response();
    }
    let repo_path = params
        .get("repo")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| state.active.lock().ok().and_then(|a| a.repo.clone()));
    let sessions = state.console.list_sessions(repo_path.as_deref());
    (StatusCode::OK, Json(json!({ "sessions": sessions }))).into_response()
}

async fn handle_console_session_create(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Option<Json<CreateConsoleSessionRequest>>,
) -> Response {
    if !console::is_allowed_origin(&headers) {
        return forbidden_origin_response();
    }
    let req = body.map(|Json(b)| b).unwrap_or_default();
    let repo = match req.repo.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(requested) => match repo_git::canonical_git_repo(Path::new(requested)) {
            Ok(canonical) => canonical,
            Err(err) => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "error": err.to_string() })),
                )
                    .into_response();
            }
        },
        None => match state.active.lock().ok().and_then(|a| a.repo.clone()) {
            Some(active) => active,
            None => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "error": "no active repository" })),
                )
                    .into_response();
            }
        },
    };
    let console = state.console.clone();
    let created =
        tokio::task::spawn_blocking(move || console.create_session(&repo, req.cols, req.rows))
            .await;
    match created {
        Ok(Ok(session)) => (StatusCode::CREATED, Json(session)).into_response(),
        Ok(Err(err)) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": err.to_string() })),
        )
            .into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": format!("console spawn task failed: {err}") })),
        )
            .into_response(),
    }
}

async fn handle_console_session_delete(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if !console::is_allowed_origin(&headers) {
        return forbidden_origin_response();
    }
    if state.console.close_session(&id) {
        (StatusCode::OK, Json(json!({ "closed": true }))).into_response()
    } else {
        (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "console session not found" })),
        )
            .into_response()
    }
}

async fn handle_console_session_ws(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Query(query): Query<ConsoleWsQuery>,
    ws: WebSocketUpgrade,
) -> Response {
    if !console::is_allowed_origin(&headers) {
        return forbidden_origin_response();
    }
    let Some(session) = state.console.get_session(&id) else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "console session not found" })),
        )
            .into_response();
    };
    let Some(token) = query.token.as_deref() else {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "missing console session token" })),
        )
            .into_response();
    };
    if !session.token_matches(token) {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({ "error": "invalid console session token" })),
        )
            .into_response();
    }
    ws.on_upgrade(move |socket| bridge_console_ws(socket, session))
}

async fn bridge_console_ws(socket: WebSocket, session: Arc<console::ConsoleSession>) {
    use futures_util::SinkExt;
    let (mut ws_tx, mut ws_rx) = futures_util::StreamExt::split(socket);
    let (backlog, mut output_rx, mut exit_rx) = session.subscribe();

    if !backlog.is_empty() && ws_tx.send(WsMessage::Binary(backlog.into())).await.is_err() {
        return;
    }

    if session.is_exited() {
        let msg = console::ServerMessage::Exit {
            exit_code: session.current_exit_code(),
        };
        if let Ok(text) = serde_json::to_string(&msg) {
            let _ = ws_tx.send(WsMessage::Text(text.into())).await;
        }
        let _ = ws_tx.close().await;
        return;
    }

    loop {
        tokio::select! {
            chunk = output_rx.recv() => {
                match chunk {
                    Ok(bytes) => {
                        if ws_tx.send(WsMessage::Binary(bytes.into())).await.is_err() {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
            exit = exit_rx.recv() => {
                let exit_code = exit.ok().flatten();
                let msg = console::ServerMessage::Exit { exit_code };
                if let Ok(text) = serde_json::to_string(&msg) {
                    let _ = ws_tx.send(WsMessage::Text(text.into())).await;
                }
                let _ = ws_tx.close().await;
                break;
            }
            incoming = ws_rx.next() => {
                match incoming {
                    Some(Ok(WsMessage::Binary(data))) => {
                        let _ = session.write_input(&data);
                    }
                    Some(Ok(WsMessage::Text(text))) => {
                        if let Ok(msg) = serde_json::from_str::<console::ClientMessage>(&text) {
                            match msg {
                                console::ClientMessage::Input { data } => {
                                    let _ = session.write_input(data.as_bytes());
                                }
                                console::ClientMessage::Resize { cols, rows } => {
                                    let _ = session.resize(cols, rows);
                                }
                            }
                        }
                    }
                    Some(Ok(WsMessage::Ping(payload))) => {
                        if ws_tx.send(WsMessage::Pong(payload)).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(WsMessage::Close(_))) | None | Some(Err(_)) => {
                        break;
                    }
                    Some(Ok(WsMessage::Pong(_))) => {}
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::to_bytes;
    use std::process::Command;

    fn init_temp_repo(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "server_{label}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        for args in [
            &["init"][..],
            &["config", "user.email", "test@topo-code.dev"][..],
            &["config", "user.name", "Topo Code Test"][..],
        ] {
            assert!(
                Command::new("git")
                    .current_dir(&dir)
                    .args(args)
                    .status()
                    .unwrap()
                    .success()
            );
        }
        std::fs::write(dir.join("src/lib.rs"), "pub fn hello() {}\n").unwrap();
        assert!(
            Command::new("git")
                .current_dir(&dir)
                .args(["add", "-A"])
                .status()
                .unwrap()
                .success()
        );
        assert!(
            Command::new("git")
                .current_dir(&dir)
                .args(["commit", "-m", "init"])
                .status()
                .unwrap()
                .success()
        );
        std::fs::canonicalize(&dir).unwrap()
    }

    fn test_state(repo: PathBuf, ready: bool, phase: &str) -> Arc<AppState> {
        test_state_with_repo(Some(repo), ready, phase)
    }

    fn test_state_with_repo(repo: Option<PathBuf>, ready: bool, phase: &str) -> Arc<AppState> {
        let index_cache = Arc::new(Mutex::new(analysis_cache::RepoIndexCache::new()));
        let (events_tx, _) = broadcast::channel(16);
        let (progress_tx, _) = broadcast::channel(16);
        let language_packs = Arc::new(Mutex::new(
            analysis_cache::LanguagePackRegistry::open(std::env::temp_dir().join(format!(
                    "topo-code-test-packs-{}-{}",
                    std::process::id(),
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_nanos())
                        .unwrap_or(0)
                )))
            .unwrap_or_else(|_| {
                analysis_cache::LanguagePackRegistry::open(
                    std::env::temp_dir().join("topo-code-test-packs-fallback"),
                )
                .unwrap_or_else(|_| panic!("open test pack registry"))
            }),
        ));
        let lsp = LspManager::new(language_packs.clone());
        let agent = Arc::new(agent::AgentRuntime::with_store(index_cache.clone(), None));
        Arc::new(AppState {
            index_cache,
            latest_worktree_delta: Arc::new(Mutex::new(WorktreeDeltaCache::default())),
            file_list_cache: Arc::new(Mutex::new(FileListCache::default())),
            events_tx,
            progress_tx,
            language_packs,
            lsp,
            console: Arc::new(console::ConsoleManager::new()),
            agent,
            active: Mutex::new(ActiveRepo {
                repo,
                phase: phase.to_string(),
                ready,
                error: None,
                warmup_token: 0,
                watcher: None,
                git_watcher: None,
                head_oid: None,
                head_symbolic_ref: None,
                head_fingerprint: None,
                progress: None,
            }),
            model_cache: Arc::new(Mutex::new(HashMap::new())),
            git_lock: tokio::sync::Mutex::new(()),
        })
    }

    fn warm_ready_state(repo: &Path) -> Arc<AppState> {
        let state = test_state(repo.to_path_buf(), false, "manifest_verification");
        {
            let mut cache = state.index_cache.lock().unwrap();
            cache.get_or_refresh(repo).unwrap();
        }
        let identity = repo_git::read_head_identity(repo).unwrap();
        {
            let mut active = state.active.lock().unwrap();
            active.head_oid = identity.head_oid;
            active.head_symbolic_ref = identity.symbolic_ref;
            active.head_fingerprint = Some(identity.fingerprint);
            active.ready = true;
            active.phase = "ready".to_string();
        }
        state
    }

    async fn response_json(resp: Response) -> serde_json::Value {
        let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[tokio::test]
    async fn no_repo_state_reports_null_repo_and_rejects_repo_endpoints() {
        let state = test_state_with_repo(None, false, "idle");

        let health = handle_health(State(state.clone())).await;
        assert_eq!(health.status(), StatusCode::OK);
        let body = response_json(health).await;
        assert!(body["repo"].is_null());
        assert_eq!(body["ready"], false);
        assert_eq!(body["phase"], "idle");

        let resp = handle_delta(State(state.clone()), Query(HashMap::new())).await;
        assert_eq!(resp.status(), StatusCode::CONFLICT);
        let body = response_json(resp).await;
        assert!(
            body["error"]
                .as_str()
                .is_some_and(|m| m.contains("no repository loaded/active"))
        );
    }

    #[tokio::test]
    async fn file_lines_rejects_agent_hidden_paths() {
        let repo = init_temp_repo("hidden_lines");
        std::fs::write(repo.join("secret.ts"), "export const secret = 1;\n").unwrap();
        std::fs::write(repo.join(".topoagentignore"), "secret.ts\n").unwrap();
        let state = warm_ready_state(&repo);
        let mut params = HashMap::new();
        params.insert("repo".to_string(), repo.to_string_lossy().to_string());
        params.insert("file".to_string(), "secret.ts".to_string());
        params.insert("start".to_string(), "1".to_string());
        params.insert("end".to_string(), "1".to_string());
        let resp = handle_file_lines(State(state), Query(params)).await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        let body = response_json(resp).await;
        assert!(
            body["error"]
                .as_str()
                .is_some_and(|m| m.contains(".topoagentignore")),
            "{body}"
        );
        let _ = std::fs::remove_dir_all(&repo);
    }

    #[tokio::test]
    async fn readiness_gate_blocks_uniform_503_and_allows_config_endpoints() {
        let repo = init_temp_repo("gate");
        let repo_str = repo.to_string_lossy().to_string();
        let state = test_state(repo.clone(), false, "manifest_verification");

        let mut params = HashMap::new();
        params.insert("repo".to_string(), repo_str.clone());
        let resp = handle_delta(State(state.clone()), Query(params.clone())).await;
        assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
        let body = response_json(resp).await;
        assert_eq!(body["error_code"], "snapshot_not_ready");
        assert_eq!(body["repo"], repo_str);
        assert!(body["message"].as_str().is_some_and(|m| !m.is_empty()));

        let mut file_params = params.clone();
        file_params.insert("file".to_string(), "src/lib.rs".to_string());
        file_params.insert("start".to_string(), "1".to_string());
        file_params.insert("end".to_string(), "2".to_string());
        let resp = handle_file_lines(State(state.clone()), Query(file_params)).await;
        assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            response_json(resp).await["error_code"],
            "snapshot_not_ready"
        );

        let mut hood_params = params.clone();
        hood_params.insert("symbol_id".to_string(), "n1".to_string());
        let resp = handle_neighborhood(State(state.clone()), Query(hood_params)).await;
        assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            response_json(resp).await["error_code"],
            "snapshot_not_ready"
        );

        let resp = handle_agent_prompt(
            State(state.clone()),
            Json(AgentPromptRequest {
                session_id: None,
                repo: Some(repo_str.clone()),
                model: None,
                model_provider_id: None,
                prompt: "hi".to_string(),
                api_key: None,
                base_url: None,
                max_turns: None,
                reasoning_effort: None,
                client_send_at_ms: None,
                anchor: None,
                surface: None,
                file: None,
                line_start: None,
                line_end: None,
                symbol: None,
            }),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            response_json(resp).await["error_code"],
            "snapshot_not_ready"
        );

        for resp in [
            handle_agent_stop(State(state.clone()), axum::body::Bytes::new()).await,
            handle_agent_reset(State(state.clone()), axum::body::Bytes::new()).await,
            handle_agent_session_load(State(state.clone()), AxumPath("s".to_string())).await,
            handle_agent_session_delete(State(state.clone()), AxumPath("s".to_string())).await,
        ] {
            assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
            assert_eq!(
                response_json(resp).await["error_code"],
                "snapshot_not_ready"
            );
        }

        // Allowed endpoints still work while readiness is false.
        let health = handle_health(State(state.clone())).await;
        assert_eq!(health.status(), StatusCode::OK);
        let health_body = response_json(health).await;
        assert_eq!(health_body["ready"], false);
        assert_eq!(health_body["phase"], "manifest_verification");
        assert_eq!(health_body["repo"], repo_str);

        let settings = handle_agent_settings_get(State(state.clone())).await;
        assert_eq!(settings.status(), StatusCode::OK);
        let repos = handle_index_repos_list(State(state.clone())).await;
        assert_eq!(repos.status(), StatusCode::OK);

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[tokio::test]
    async fn repo_load_switches_active_repo_and_rejects_non_active_requests() {
        let repo1 = init_temp_repo("switch_one");
        let repo2 = init_temp_repo("switch_two");
        let state = test_state(repo1.clone(), true, "ready");

        let resp = handle_repo_load(
            State(state.clone()),
            Json(RepoLoadRequest {
                repo: repo2.to_string_lossy().to_string(),
            }),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        let body = response_json(resp).await;
        assert_eq!(body["repo"], repo2.to_string_lossy().to_string());
        assert!(body["ready"].is_boolean());

        // Wait for warmup to complete (manifest verification, context, HEAD).
        for _ in 0..200 {
            if state.active.lock().unwrap().ready {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        {
            let active = state.active.lock().unwrap();
            assert!(active.ready, "expected warmup to finish");
            assert!(active.watcher.is_some(), "expected active watcher");
            assert!(
                active.git_watcher.is_some(),
                "expected active git metadata watcher"
            );
            assert!(active.head_oid.is_some(), "expected resolved HEAD identity");
            assert_eq!(active.repo, Some(repo2.clone()));
            assert!(active.warmup_token >= 1);
        }
        assert_eq!(
            state
                .index_cache
                .lock()
                .unwrap()
                .working_manifest(&repo2)
                .map(|m| m.complete),
            Some(true)
        );

        // Non-active repo requests fail clearly.
        let mut old_params = HashMap::new();
        old_params.insert("repo".to_string(), repo1.to_string_lossy().to_string());
        let resp = handle_delta(State(state.clone()), Query(old_params)).await;
        assert_eq!(resp.status(), StatusCode::CONFLICT);
        let body = response_json(resp).await;
        assert!(
            body["error"]
                .as_str()
                .is_some_and(|m| m.contains("repo not loaded/active"))
        );

        // Active repo delta endpoint is available after readiness.
        let mut new_params = HashMap::new();
        new_params.insert("repo".to_string(), repo2.to_string_lossy().to_string());
        let resp = handle_delta(State(state.clone()), Query(new_params)).await;
        assert_eq!(resp.status(), StatusCode::OK);

        let _ = std::fs::remove_dir_all(&repo1);
        let _ = std::fs::remove_dir_all(&repo2);
    }

    #[tokio::test]
    async fn warmup_emits_phase_progress_and_becomes_ready_after_head_resolution() {
        let repo = init_temp_repo("phases");
        let state = test_state(repo.clone(), false, "manifest_verification");
        let mut rx = state.progress_tx.subscribe();
        let _ = activate_repo(state.clone(), &repo).await.unwrap();

        let mut phases = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            let Ok(payload) = tokio::time::timeout(Duration::from_millis(200), rx.recv()).await
            else {
                continue;
            };
            let Ok(payload) = payload else { continue };
            phases.push(payload.phase.clone());
            if payload.phase == "ready" && payload.finished {
                break;
            }
        }
        assert!(
            phases.contains(&"manifest_verification".to_string()),
            "{phases:?}"
        );
        assert!(phases.contains(&"context_build".to_string()), "{phases:?}");
        assert!(
            phases.contains(&"head_resolution".to_string()),
            "{phases:?}"
        );
        assert!(phases.contains(&"ready".to_string()), "{phases:?}");
        assert!(state.active.lock().unwrap().ready);
        let _ = std::fs::remove_dir_all(&repo);
    }

    #[tokio::test]
    async fn embedded_server_shutdown_completes_gracefully() {
        let (port, handle) = spawn_server(None, 0, None).await.unwrap();
        assert!(port > 0);
        handle.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn semantic_status_reports_per_target_lsp_state() {
        let repo = init_temp_repo("semantic_status");
        std::fs::write(
            repo.join("Cargo.toml"),
            "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        let repo_str = repo.to_string_lossy().to_string();
        let state = warm_ready_state(&repo);
        let mut params = HashMap::new();
        params.insert("repo".to_string(), repo_str.clone());
        let body =
            response_json(handle_semantic_status(State(state.clone()), Query(params)).await).await;
        assert!(body["targets"].is_array(), "{body}");
        assert!(
            body["targets"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t["pack_id"] == "rust" && t["state"] == "stopped"),
            "{body}"
        );
        let _ = std::fs::remove_dir_all(&repo);
    }

    #[tokio::test]
    async fn head_commit_and_branch_switch_invalidate_delta_and_emit_refresh() {
        let repo = init_temp_repo("head_refresh");
        let repo_str = repo.to_string_lossy().to_string();
        let state = warm_ready_state(&repo);
        let mut params = HashMap::new();
        params.insert("repo".to_string(), repo_str.clone());

        // Working-tree modification against v1 HEAD.
        std::fs::write(repo.join("src/lib.rs"), "pub fn hello_v2() {}\n").unwrap();
        {
            let mut cache = state.index_cache.lock().unwrap();
            cache
                .sync_paths(&repo, &["src/lib.rs".to_string()])
                .unwrap();
        }
        let resp = handle_delta(State(state.clone()), Query(params.clone())).await;
        assert_eq!(resp.status(), StatusCode::OK);
        let first = response_json(resp).await;
        assert!(
            first["symbols"]
                .as_array()
                .unwrap()
                .iter()
                .any(|n| n["name"] == "hello_v2")
        );

        let mut events = state.events_tx.subscribe();
        // Commit the already-indexed working content: HEAD moves without a working-tree change.
        assert!(
            Command::new("git")
                .current_dir(&repo)
                .args(["add", "-A"])
                .status()
                .unwrap()
                .success()
        );
        assert!(
            Command::new("git")
                .current_dir(&repo)
                .args(["commit", "-m", "v2"])
                .status()
                .unwrap()
                .success()
        );

        // No watcher is installed in this unit-test state; request-boundary fingerprint check
        // acts as the missed-event safety net, invalidates the delta cache, and emits refresh.
        let resp = handle_delta(State(state.clone()), Query(params.clone())).await;
        assert_eq!(resp.status(), StatusCode::OK);
        let second = response_json(resp).await;
        assert!(second["symbols"].as_array().unwrap().is_empty(), "{second}");
        assert!(
            events.try_recv().is_ok(),
            "expected delta_updated refresh event"
        );

        // Branch switch to another ref at the same commit is also detected/refreshed.
        let old_symbolic = state.active.lock().unwrap().head_symbolic_ref.clone();
        assert!(
            Command::new("git")
                .current_dir(&repo)
                .args(["checkout", "-b", "feature"])
                .status()
                .unwrap()
                .success()
        );
        let resp = handle_delta(State(state.clone()), Query(params)).await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert!(
            events.try_recv().is_ok(),
            "expected refresh event on branch switch"
        );
        let new_symbolic = state.active.lock().unwrap().head_symbolic_ref.clone();
        assert_ne!(old_symbolic, new_symbolic);
        assert_eq!(new_symbolic.as_deref(), Some("refs/heads/feature"));

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn git_metadata_path_filter_ignores_index_locks_and_object_churn() {
        let git_dir = Path::new("/repo/.git");
        let common_dir = Path::new("/common/git");
        let reftable = false;
        assert!(is_ref_metadata_path(
            &git_dir.join("HEAD"),
            git_dir,
            common_dir,
            reftable
        ));
        assert!(is_ref_metadata_path(
            &common_dir.join("packed-refs"),
            git_dir,
            common_dir,
            reftable
        ));
        assert!(is_ref_metadata_path(
            &common_dir.join("refs/heads/main"),
            git_dir,
            common_dir,
            reftable
        ));
        assert!(!is_ref_metadata_path(
            &git_dir.join("index"),
            git_dir,
            common_dir,
            reftable
        ));
        assert!(!is_ref_metadata_path(
            &common_dir.join("refs/heads/main.lock"),
            git_dir,
            common_dir,
            reftable
        ));
        assert!(!is_ref_metadata_path(
            &common_dir.join("objects/ab/cdef"),
            git_dir,
            common_dir,
            reftable
        ));

        // Reftable refs live under `reftable/` instead of `refs/`; packed-refs/HEAD still match.
        let reftable = true;
        assert!(is_ref_metadata_path(
            &common_dir.join("reftable/tables.list"),
            git_dir,
            common_dir,
            reftable
        ));
        assert!(is_ref_metadata_path(
            &common_dir.join("reftable/0x000000000001-0x000000000002-abc.ref"),
            git_dir,
            common_dir,
            reftable
        ));
        assert!(!is_ref_metadata_path(
            &common_dir.join("refs/heads/main"),
            git_dir,
            common_dir,
            reftable
        ));
        assert!(!is_ref_metadata_path(
            &common_dir.join("reftable/table.lock"),
            git_dir,
            common_dir,
            reftable
        ));
    }

    #[tokio::test]
    async fn reftable_git_metadata_watcher_tracks_branch_switch_and_commit() {
        let main = init_temp_repo("reftable_watcher");
        let repo = main.join("rt");
        let supported = Command::new("git")
            .current_dir(&main)
            .args(["init", "--ref-format=reftable", "rt"])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        assert!(
            Command::new("git")
                .current_dir(&repo)
                .args(["config", "user.email", "test@topo-code.dev"])
                .status()
                .unwrap()
                .success()
        );
        assert!(
            Command::new("git")
                .current_dir(&repo)
                .args(["config", "user.name", "Topo Code Test"])
                .status()
                .unwrap()
                .success()
        );
        if !supported {
            // Older git cannot create reftable repos in this environment; detection still works
            // when the reftable metadata directory exists.
            std::fs::create_dir_all(repo.join(".git/reftable")).unwrap();
        }
        assert!(repo_git::is_reftable_repo(&repo));
        let repo = std::fs::canonicalize(&repo).unwrap();
        let state = test_state(repo.clone(), false, "manifest_verification");
        let _ = activate_repo(state.clone(), &repo).await.unwrap();
        for _ in 0..300 {
            if state.active.lock().unwrap().ready {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        {
            let active = state.active.lock().unwrap();
            assert!(active.ready);
            assert!(
                active.git_watcher.is_some(),
                "expected reftable repo to install a git metadata watcher"
            );
        }
        if !supported {
            // With an older git the repo is unborn with no commits to watch; the detection +
            // watcher-install path is all we can assert.
            let _ = std::fs::remove_dir_all(&main);
            return;
        }
        let mut events = state.events_tx.subscribe();
        let old_oid = state.active.lock().unwrap().head_oid.clone();
        assert!(
            Command::new("git")
                .current_dir(&repo)
                .args(["checkout", "-b", "feature"])
                .status()
                .unwrap()
                .success()
        );
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut saw_event = false;
        while Instant::now() < deadline {
            match tokio::time::timeout(Duration::from_millis(100), events.recv()).await {
                Ok(Ok(_)) => {
                    saw_event = true;
                    break;
                }
                _ => {
                    if state.active.lock().unwrap().head_oid != old_oid {
                        break;
                    }
                }
            }
        }
        assert!(saw_event, "reftable branch switch should emit refresh");
        let old_oid = state.active.lock().unwrap().head_oid.clone();
        assert!(
            Command::new("git")
                .current_dir(&repo)
                .args(["commit", "--allow-empty", "-m", "reftable-commit"])
                .status()
                .unwrap()
                .success()
        );
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut saw_event = false;
        while Instant::now() < deadline {
            match tokio::time::timeout(Duration::from_millis(100), events.recv()).await {
                Ok(Ok(_)) => {
                    saw_event = true;
                    break;
                }
                _ => {
                    if state.active.lock().unwrap().head_oid != old_oid {
                        break;
                    }
                }
            }
        }
        assert!(saw_event, "reftable commit should emit refresh");
        let _ = std::fs::remove_dir_all(&main);
    }

    #[tokio::test]
    async fn linked_worktree_git_metadata_watcher_tracks_empty_commit() {
        let main = init_temp_repo("linked_main");
        let wt = main.join("wt");
        assert!(
            Command::new("git")
                .current_dir(&main)
                .args([
                    "worktree",
                    "add",
                    wt.to_string_lossy().as_ref(),
                    "-b",
                    "wtbranch"
                ])
                .status()
                .unwrap()
                .success()
        );
        let wt = std::fs::canonicalize(&wt).unwrap();
        let state = test_state(wt.clone(), false, "manifest_verification");
        let _ = activate_repo(state.clone(), &wt).await.unwrap();
        for _ in 0..300 {
            if state.active.lock().unwrap().ready {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        {
            let active = state.active.lock().unwrap();
            assert!(active.ready);
            assert!(active.git_watcher.is_some());
            assert_eq!(
                active.head_symbolic_ref.as_deref(),
                Some("refs/heads/wtbranch")
            );
        }
        let old_oid = state.active.lock().unwrap().head_oid.clone();
        let mut events = state.events_tx.subscribe();
        assert!(
            Command::new("git")
                .current_dir(&wt)
                .args(["commit", "--allow-empty", "-m", "empty"])
                .status()
                .unwrap()
                .success()
        );
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut saw_event = false;
        while Instant::now() < deadline {
            match tokio::time::timeout(Duration::from_millis(100), events.recv()).await {
                Ok(Ok(_)) => {
                    saw_event = true;
                    break;
                }
                _ => {
                    if state.active.lock().unwrap().head_oid != old_oid {
                        break;
                    }
                }
            }
        }
        let new_oid = state.active.lock().unwrap().head_oid.clone();
        assert_ne!(old_oid, new_oid, "linked worktree HEAD should update");
        assert!(saw_event, "linked worktree HEAD update should emit refresh");
        let _ = Command::new("git")
            .current_dir(&main)
            .args([
                "worktree",
                "remove",
                "--force",
                wt.to_string_lossy().as_ref(),
            ])
            .status();
        let _ = std::fs::remove_dir_all(&main);
    }

    #[tokio::test]
    async fn working_tree_watcher_batch_updates_manifest_context_and_emits_refresh() {
        let repo = init_temp_repo("watcher_tree");
        let state = test_state(repo.clone(), false, "manifest_verification");
        let _ = activate_repo(state.clone(), &repo).await.unwrap();
        for _ in 0..300 {
            if state.active.lock().unwrap().ready {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(state.active.lock().unwrap().ready);
        let gen_before = state
            .index_cache
            .lock()
            .unwrap()
            .working_generation(&repo)
            .unwrap();
        let mut events = state.events_tx.subscribe();

        // Two-file burst: watcher batches both mutations into one snapshot update.
        std::fs::write(repo.join("src/lib.rs"), "pub fn hello_v2() {}\n").unwrap();
        std::fs::write(repo.join("src/second.rs"), "pub fn second_fn() {}\n").unwrap();

        let deadline = Instant::now() + Duration::from_secs(4);
        let mut saw_event = false;
        while Instant::now() < deadline {
            if let Ok(Ok(_)) = tokio::time::timeout(Duration::from_millis(150), events.recv()).await
            {
                saw_event = true;
                break;
            }
        }
        assert!(
            saw_event,
            "expected delta_updated refresh from working-tree watcher"
        );
        {
            let cache = state.index_cache.lock().unwrap();
            let manifest = cache.working_manifest(&repo).unwrap();
            assert!(manifest.entries.contains_key("src/second.rs"));
            assert!(manifest.generation > gen_before);
            let index = cache.get_cached_index(&repo).unwrap();
            assert!(
                index.files.iter().any(|f| f.path == "src/second.rs"
                    && f.symbols.iter().any(|s| s.name == "second_fn"))
            );
            assert!(
                index
                    .files
                    .iter()
                    .any(|f| f.path == "src/lib.rs"
                        && f.symbols.iter().any(|s| s.name == "hello_v2"))
            );
        }

        let mut params = HashMap::new();
        params.insert("repo".to_string(), repo.to_string_lossy().to_string());
        let resp = handle_delta(State(state.clone()), Query(params)).await;
        assert_eq!(resp.status(), StatusCode::OK);
        let delta = response_json(resp).await;
        assert!(
            delta["symbols"]
                .as_array()
                .unwrap()
                .iter()
                .any(|n| n["name"] == "second_fn")
        );
        let nodes = delta["symbols"].as_array().unwrap();
        assert!(nodes.iter().any(|n| n["name"] == "hello_v2"));
        let hello = nodes
            .iter()
            .find(|n| n["name"] == "hello_v2")
            .expect("hello_v2 node");
        assert!(
            hello["text_diff"]
                .as_str()
                .is_some_and(|d| d.contains("hello_v2"))
        );

        // Drill-down endpoint materializes the specific node projection.
        let handle = hello["handle"].as_str().unwrap().to_string();
        let mut detail_params = HashMap::new();
        detail_params.insert("repo".to_string(), repo.to_string_lossy().to_string());
        detail_params.insert("symbol_id".to_string(), handle.clone());
        let detail = handle_symbol_detail(State(state.clone()), Query(detail_params.clone())).await;
        assert_eq!(detail.status(), StatusCode::OK);
        let detail_body = response_json(detail).await;
        assert!(
            detail_body["text_diff"]
                .as_str()
                .is_some_and(|d| d.contains("hello_v2"))
        );

        let hood = handle_neighborhood(State(state.clone()), Query(detail_params)).await;
        assert_eq!(hood.status(), StatusCode::OK);
        let hood_body = response_json(hood).await;
        assert!(
            hood_body["target"]["text_diff"]
                .as_str()
                .is_some_and(|d| d.contains("hello_v2"))
        );

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[tokio::test]
    async fn working_tree_watcher_watches_newly_created_subdirectories() {
        let repo = init_temp_repo("watcher_new_subdir");
        let state = test_state(repo.clone(), false, "manifest_verification");
        let _ = activate_repo(state.clone(), &repo).await.unwrap();
        for _ in 0..300 {
            if state.active.lock().unwrap().ready {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(state.active.lock().unwrap().ready);
        let mut events = state.events_tx.subscribe();

        // Create a new directory first, wait for its watch to attach, then create a file inside it.
        let subdir = repo.join("src/nested/deep");
        std::fs::create_dir_all(&subdir).unwrap();
        tokio::time::sleep(Duration::from_millis(700)).await;

        std::fs::write(subdir.join("mod.rs"), "pub fn nested_fn() {}\n").unwrap();

        let deadline = Instant::now() + Duration::from_secs(4);
        let mut saw_event = false;
        while Instant::now() < deadline {
            if let Ok(Ok(_)) = tokio::time::timeout(Duration::from_millis(150), events.recv()).await
            {
                let cache = state.index_cache.lock().unwrap();
                if let Some(index) = cache.get_cached_index(&repo)
                    && index.files.iter().any(|f| {
                        f.path == "src/nested/deep/mod.rs"
                            && f.symbols.iter().any(|s| s.name == "nested_fn")
                    })
                {
                    saw_event = true;
                    break;
                }
            }
        }
        assert!(
            saw_event,
            "expected newly created subdirectory file to be watched and indexed"
        );
        let _ = std::fs::remove_dir_all(&repo);
    }

    #[tokio::test]
    async fn files_tree_read_and_save_enforce_guards_and_optimistic_concurrency() {
        let repo = init_temp_repo("files_api");
        std::fs::write(repo.join(".gitignore"), "ignored/\n").unwrap();
        std::fs::create_dir_all(repo.join("ignored")).unwrap();
        std::fs::create_dir_all(repo.join("src/nested")).unwrap();
        std::fs::write(repo.join("ignored/skip.rs"), "fn skip() {}\n").unwrap();
        std::fs::write(repo.join("src/nested/mod.rs"), "pub fn nested() {}\n").unwrap();
        std::fs::write(repo.join("bin.dat"), [0xff, 0xfe, 0x00]).unwrap();
        std::fs::write(
            repo.join("big.txt"),
            vec![b'a'; super::files::MAX_EDITOR_FILE_BYTES as usize + 1],
        )
        .unwrap();
        let state = test_state(repo.clone(), true, "ready");

        let mut tree_params = HashMap::new();
        tree_params.insert("repo".to_string(), repo.to_string_lossy().to_string());
        let tree = handle_files_tree(State(state.clone()), Query(tree_params.clone())).await;
        assert_eq!(tree.status(), StatusCode::OK);
        let tree_body = response_json(tree).await;
        let root_entries = tree_body["entries"].as_array().unwrap();
        assert!(
            root_entries
                .iter()
                .any(|e| e["path"] == "src" && e["kind"] == "dir")
        );
        assert!(!root_entries.iter().any(|e| e["path"] == ".git"));
        assert!(!root_entries.iter().any(|e| e["path"] == "ignored"));

        tree_params.insert("path".to_string(), "src".to_string());
        let src_tree = handle_files_tree(State(state.clone()), Query(tree_params)).await;
        let src_body = response_json(src_tree).await;
        assert!(
            src_body["entries"]
                .as_array()
                .unwrap()
                .iter()
                .any(|e| e["path"] == "src/nested" && e["kind"] == "dir")
        );
        assert!(
            src_body["entries"]
                .as_array()
                .unwrap()
                .iter()
                .all(|e| e["path"] != "src/nested/mod.rs")
        );

        let mut read_params = HashMap::new();
        read_params.insert("repo".to_string(), repo.to_string_lossy().to_string());
        read_params.insert("file".to_string(), "src/lib.rs".to_string());
        let read = handle_files_read(State(state.clone()), Query(read_params.clone())).await;
        assert_eq!(read.status(), StatusCode::OK);
        let read_body = response_json(read).await;
        assert_eq!(read_body["content"], "pub fn hello() {}\n");
        assert!(!read_body["read_only"].as_bool().unwrap());
        let original_hash = read_body["hash"].as_str().unwrap().to_string();

        read_params.insert("file".to_string(), "bin.dat".to_string());
        let bin = handle_files_read(State(state.clone()), Query(read_params.clone())).await;
        let bin_body = response_json(bin).await;
        assert_eq!(bin_body["binary"], true);
        assert!(bin_body["content"].is_null());
        assert_eq!(bin_body["read_only"], true);

        read_params.insert("file".to_string(), "big.txt".to_string());
        let big = handle_files_read(State(state.clone()), Query(read_params.clone())).await;
        let big_body = response_json(big).await;
        assert_eq!(big_body["too_large"], true);
        assert!(big_body["content"].is_null());

        read_params.insert("file".to_string(), "../etc/passwd".to_string());
        let traversal = handle_files_read(State(state.clone()), Query(read_params.clone())).await;
        assert_eq!(traversal.status(), StatusCode::BAD_REQUEST);
        read_params.insert("file".to_string(), "/etc/passwd".to_string());
        let absolute = handle_files_read(State(state.clone()), Query(read_params)).await;
        assert_eq!(absolute.status(), StatusCode::BAD_REQUEST);

        // External edit invalidates the stale hash and returns the current content on conflict.
        std::fs::write(repo.join("src/lib.rs"), "pub fn external() {}\n").unwrap();
        let conflict = handle_files_save(
            State(state.clone()),
            Json(SaveFileRequest {
                repo: Some(repo.to_string_lossy().to_string()),
                file: "src/lib.rs".to_string(),
                content: "pub fn mine() {}\n".to_string(),
                base_hash: Some(original_hash.clone()),
                base_mtime_ms: None,
            }),
        )
        .await;
        assert_eq!(conflict.status(), StatusCode::CONFLICT);
        let conflict_body = response_json(conflict).await;
        assert_eq!(conflict_body["code"], "conflict");
        assert_eq!(conflict_body["current_content"], "pub fn external() {}\n");
        let current_hash = conflict_body["current_hash"].as_str().unwrap().to_string();

        let saved = handle_files_save(
            State(state.clone()),
            Json(SaveFileRequest {
                repo: Some(repo.to_string_lossy().to_string()),
                file: "src/lib.rs".to_string(),
                content: "pub fn mine() {}\n".to_string(),
                base_hash: Some(current_hash),
                base_mtime_ms: None,
            }),
        )
        .await;
        assert_eq!(saved.status(), StatusCode::OK);
        let saved_body = response_json(saved).await;
        assert!(saved_body["hash"].as_str().is_some());
        assert_eq!(
            std::fs::read_to_string(repo.join("src/lib.rs")).unwrap(),
            "pub fn mine() {}\n"
        );

        let dirty = handle_editor_buffer(
            State(state.clone()),
            Json(EditorBufferRequest {
                repo: Some(repo.to_string_lossy().to_string()),
                file: "src/lib.rs".to_string(),
                content: Some("pub fn unsaved() {}\n".to_string()),
                dirty: true,
            }),
        )
        .await;
        assert_eq!(dirty.status(), StatusCode::OK);
        assert!(
            state
                .agent
                .dirty_buffers()
                .lock()
                .unwrap()
                .is_dirty(&repo, "src/lib.rs")
        );

        let clean = handle_editor_buffer(
            State(state.clone()),
            Json(EditorBufferRequest {
                repo: Some(repo.to_string_lossy().to_string()),
                file: "src/lib.rs".to_string(),
                content: None,
                dirty: false,
            }),
        )
        .await;
        assert_eq!(clean.status(), StatusCode::OK);
        assert!(
            !state
                .agent
                .dirty_buffers()
                .lock()
                .unwrap()
                .is_dirty(&repo, "src/lib.rs")
        );

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[tokio::test]
    async fn files_list_respects_tree_visibility() {
        let repo = init_temp_repo("files_list");
        std::fs::write(repo.join(".gitignore"), "ignored/\n").unwrap();
        std::fs::write(repo.join(".topoagentignore"), "secret.txt\n").unwrap();
        std::fs::create_dir_all(repo.join("ignored")).unwrap();
        std::fs::create_dir_all(repo.join("src/nested")).unwrap();
        std::fs::write(repo.join("ignored/skip.rs"), "fn skip() {}\n").unwrap();
        std::fs::write(repo.join("src/nested/mod.rs"), "pub fn nested() {}\n").unwrap();
        std::fs::write(repo.join("secret.txt"), "hide me\n").unwrap();
        std::fs::write(repo.join("README.md"), "# hello\n").unwrap();
        let state = test_state(repo.clone(), true, "ready");

        let mut params = HashMap::new();
        params.insert("repo".to_string(), repo.to_string_lossy().to_string());
        let resp = handle_files_list(State(state.clone()), Query(params)).await;
        assert_eq!(resp.status(), StatusCode::OK);
        let body = response_json(resp).await;
        assert_eq!(body["truncated"], false);
        let files = body["files"].as_array().unwrap();
        let paths: Vec<&str> = files.iter().map(|f| f["path"].as_str().unwrap()).collect();
        assert!(paths.contains(&"src/lib.rs"));
        assert!(paths.contains(&"src/nested/mod.rs"));
        assert!(paths.contains(&"README.md"));
        assert!(paths.contains(&".gitignore"));
        assert!(!paths.iter().any(|p| p.starts_with("ignored/")));
        assert!(!paths.contains(&"secret.txt"));
        assert!(!paths.iter().any(|p| p.starts_with(".git/")));
        assert!(paths.windows(2).all(|w| w[0] <= w[1]));
        let lib = files.iter().find(|f| f["path"] == "src/lib.rs").unwrap();
        assert_eq!(lib["language"], "rust");

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[tokio::test]
    async fn git_actions_status_stage_commit_stash_apply_and_origin_guard() {
        let repo = init_temp_repo("git_actions");
        std::fs::write(
            repo.join("src/lib.rs"),
            "pub fn hello() { /* changed */ }\n",
        )
        .unwrap();
        std::fs::write(repo.join("notes.txt"), "new\n").unwrap();
        let state = warm_ready_state(&repo);
        let repo_str = repo.to_string_lossy().to_string();
        let mut params = HashMap::new();
        params.insert("repo".to_string(), repo_str.clone());

        let resp = handle_git_status(
            State(state.clone()),
            HeaderMap::new(),
            Query(params.clone()),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        let body = response_json(resp).await;
        let files = body["files"].as_array().unwrap();
        assert_eq!(files.len(), 2);
        assert!(files.iter().all(|file| file["staged"] == false));

        let resp = handle_git_stage(
            State(state.clone()),
            HeaderMap::new(),
            Json(GitStageRequest {
                repo: Some(repo_str.clone()),
                files: vec!["src/lib.rs".to_string(), "notes.txt".to_string()],
                staged: true,
            }),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        let body = response_json(resp).await;
        assert!(
            body["files"]
                .as_array()
                .unwrap()
                .iter()
                .all(|file| file["staged"] == true)
        );

        let resp = handle_git_commit(
            State(state.clone()),
            HeaderMap::new(),
            Json(GitCommitRequest {
                repo: Some(repo_str.clone()),
                message: "commit from test".to_string(),
            }),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);

        let resp = handle_git_status(
            State(state.clone()),
            HeaderMap::new(),
            Query(params.clone()),
        )
        .await;
        assert!(
            response_json(resp).await["files"]
                .as_array()
                .unwrap()
                .is_empty()
        );

        std::fs::write(
            repo.join("src/lib.rs"),
            "pub fn hello() { /* stashed */ }\n",
        )
        .unwrap();
        let resp = handle_git_stash(
            State(state.clone()),
            HeaderMap::new(),
            Json(GitRepoRequest {
                repo: Some(repo_str.clone()),
            }),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        let resp = handle_git_status(
            State(state.clone()),
            HeaderMap::new(),
            Query(params.clone()),
        )
        .await;
        assert!(
            response_json(resp).await["files"]
                .as_array()
                .unwrap()
                .is_empty()
        );

        let resp = handle_git_stash_apply(
            State(state.clone()),
            HeaderMap::new(),
            Json(GitRepoRequest {
                repo: Some(repo_str.clone()),
            }),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        let resp = handle_git_status(
            State(state.clone()),
            HeaderMap::new(),
            Query(params.clone()),
        )
        .await;
        let body = response_json(resp).await;
        assert!(
            body["files"]
                .as_array()
                .unwrap()
                .iter()
                .any(|file| file["path"] == "src/lib.rs")
        );

        let resp = handle_git_push(
            State(state.clone()),
            HeaderMap::new(),
            Json(GitRepoRequest {
                repo: Some(repo_str.clone()),
            }),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::CREATED);
        let body = response_json(resp).await;
        assert!(body["id"].is_string());
        assert!(body["token"].is_string());
        assert!(state.console.list_sessions(Some(&repo)).is_empty());
        state.console.shutdown_all();

        let mut headers = HeaderMap::new();
        headers.insert("origin", "https://evil.example".parse().unwrap());
        let resp = handle_git_status(State(state), headers, Query(params)).await;
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
        let _ = std::fs::remove_dir_all(&repo);
    }

    #[tokio::test]
    async fn git_branch_info_switch_fetch_and_pull_endpoints() {
        let repo = init_temp_repo("git_branches");
        let state = warm_ready_state(&repo);
        let repo_str = repo.to_string_lossy().to_string();
        let mut params = HashMap::new();
        params.insert("repo".to_string(), repo_str.clone());

        let resp = handle_git_info(
            State(state.clone()),
            HeaderMap::new(),
            Query(params.clone()),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        let body = response_json(resp).await;
        let current = body["branch"].as_str().unwrap().to_string();
        assert_eq!(body["detached"], false);
        assert!(body["head_oid"].is_string());
        assert!(body["upstream"].is_null());

        assert!(
            Command::new("git")
                .current_dir(&repo)
                .args(["branch", "feature"])
                .status()
                .unwrap()
                .success()
        );

        let resp = handle_git_branches(
            State(state.clone()),
            HeaderMap::new(),
            Query(params.clone()),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        let body = response_json(resp).await;
        assert_eq!(body["current"], current);
        assert!(
            body["local"]
                .as_array()
                .unwrap()
                .iter()
                .any(|branch| branch == "feature")
        );

        let resp = handle_git_switch(
            State(state.clone()),
            HeaderMap::new(),
            Json(GitSwitchRequest {
                repo: Some(repo_str.clone()),
                branch: "feature".to_string(),
            }),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        let resp = handle_git_info(
            State(state.clone()),
            HeaderMap::new(),
            Query(params.clone()),
        )
        .await;
        assert_eq!(response_json(resp).await["branch"], "feature");
        assert_eq!(
            state.active.lock().unwrap().head_symbolic_ref.as_deref(),
            Some("refs/heads/feature")
        );

        let resp = handle_git_switch(
            State(state.clone()),
            HeaderMap::new(),
            Json(GitSwitchRequest {
                repo: Some(repo_str.clone()),
                branch: "does-not-exist".to_string(),
            }),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);

        assert!(
            Command::new("git")
                .current_dir(&repo)
                .args(["remote", "add", "origin", "."])
                .status()
                .unwrap()
                .success()
        );
        assert!(
            Command::new("git")
                .current_dir(&repo)
                .args(["update-ref", "refs/remotes/origin/main", "HEAD"])
                .status()
                .unwrap()
                .success()
        );
        assert!(
            Command::new("git")
                .current_dir(&repo)
                .args(["branch", "--set-upstream-to=origin/main"])
                .status()
                .unwrap()
                .success()
        );

        let resp = handle_git_info(
            State(state.clone()),
            HeaderMap::new(),
            Query(params.clone()),
        )
        .await;
        assert_eq!(response_json(resp).await["upstream"], "origin/main");

        let resp = handle_git_fetch(
            State(state.clone()),
            HeaderMap::new(),
            Json(GitRepoRequest {
                repo: Some(repo_str.clone()),
            }),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::CREATED);
        assert!(response_json(resp).await["id"].is_string());
        assert!(state.console.list_sessions(Some(&repo)).is_empty());
        state.console.shutdown_all();

        let resp = handle_git_pull(
            State(state.clone()),
            HeaderMap::new(),
            Json(GitRepoRequest {
                repo: Some(repo_str.clone()),
            }),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::CREATED);
        assert!(response_json(resp).await["id"].is_string());
        state.console.shutdown_all();

        let resp = handle_git_pull_branch(
            State(state.clone()),
            HeaderMap::new(),
            Json(GitPullBranchRequest {
                repo: Some(repo_str.clone()),
                remote: "origin".to_string(),
                branch: "main".to_string(),
            }),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::CREATED);
        assert!(response_json(resp).await["id"].is_string());
        state.console.shutdown_all();

        let resp = handle_git_pull_branch(
            State(state.clone()),
            HeaderMap::new(),
            Json(GitPullBranchRequest {
                repo: Some(repo_str.clone()),
                remote: "origin".to_string(),
                branch: "missing".to_string(),
            }),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);

        let mut headers = HeaderMap::new();
        headers.insert("origin", "https://evil.example".parse().unwrap());
        let resp = handle_git_info(State(state), headers, Query(params)).await;
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
        let _ = std::fs::remove_dir_all(&repo);
    }
}
