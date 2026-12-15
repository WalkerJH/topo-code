use anyhow::Result;
use axum::Router;
use axum::extract::{Json, Path as AxumPath, Query, State};
use axum::http::StatusCode;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use notify_debouncer_mini::notify::event::ModifyKind;
use notify_debouncer_mini::notify::{
    Event as NotifyEvent, EventKind, RecommendedWatcher, RecursiveMode, Watcher,
    recommended_watcher,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeSet, HashMap};
use std::convert::Infallible;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::broadcast;
use tokio_stream::StreamExt;
use tokio_stream::wrappers::BroadcastStream;
use topos_protocol::SystemDelta;
use tower_http::cors::CorsLayer;
use tower_http::services::{ServeDir, ServeFile};

#[derive(Default)]
struct DeltaCache {
    key: Option<(PathBuf, String, Option<String>)>,
    delta: Option<SystemDelta>,
    enriched: bool,
}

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
    models: Vec<topos_agent::ModelInfo>,
}

const MODEL_CACHE_TTL: Duration = Duration::from_secs(600);

struct ActiveRepo {
    repo: PathBuf,
    phase: String,
    ready: bool,
    error: Option<String>,
    warmup_token: u64,
    watcher: Option<RecommendedWatcher>,
    progress: Option<IndexProgressPayload>,
}

struct AppState {
    default_repo: PathBuf,
    index_cache: Arc<Mutex<topos_core::RepoIndexCache>>,
    delta_cache: Arc<Mutex<DeltaCache>>,
    events_tx: broadcast::Sender<DeltaUpdatedPayload>,
    progress_tx: broadcast::Sender<IndexProgressPayload>,
    agent: Arc<topos_agent::AgentRuntime>,
    active: Mutex<ActiveRepo>,
    model_cache: Arc<Mutex<HashMap<(String, String), ModelCacheEntry>>>,
}

/// Runs an async HTTP + SSE server for the Topo Code Inspector & Harness UI (with CORS enabled).
/// Optionally serves built static UI assets if `dist_dir` is provided.
pub fn run_http_server(default_repo: PathBuf, port: u16, dist_dir: Option<PathBuf>) -> Result<()> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    rt.block_on(serve_async(default_repo, port, dist_dir))
}

/// Binds the HTTP + SSE server (pass `port = 0` for an ephemeral port) and spawns it
/// on the current Tokio runtime, returning the bound port and server task handle.
pub async fn spawn_server(
    default_repo: PathBuf,
    port: u16,
    dist_dir: Option<PathBuf>,
) -> Result<(u16, tokio::task::JoinHandle<Result<()>>)> {
    let (listener, bound_port, app) = prepare_server(default_repo, port, dist_dir).await?;
    let handle = tokio::spawn(async move {
        axum::serve(listener, app).await?;
        Ok(())
    });
    Ok((bound_port, handle))
}

async fn serve_async(default_repo: PathBuf, port: u16, dist_dir: Option<PathBuf>) -> Result<()> {
    let (listener, bound_port, app) = prepare_server(default_repo, port, dist_dir).await?;
    eprintln!("topos server listening on http://127.0.0.1:{bound_port}");
    axum::serve(listener, app).await?;
    Ok(())
}

async fn prepare_server(
    default_repo: PathBuf,
    port: u16,
    dist_dir: Option<PathBuf>,
) -> Result<(tokio::net::TcpListener, u16, Router)> {
    let canonical_default = topos_core::canonical_git_repo(&default_repo)?;
    let (events_tx, _) = broadcast::channel::<DeltaUpdatedPayload>(64);
    let (progress_tx, _) = broadcast::channel::<IndexProgressPayload>(64);
    let index_cache = Arc::new(Mutex::new(topos_core::RepoIndexCache::open_default()));
    let delta_cache = Arc::new(Mutex::new(DeltaCache::default()));
    let agent = Arc::new(topos_agent::AgentRuntime::new(index_cache.clone()));

    let state = Arc::new(AppState {
        default_repo: canonical_default.clone(),
        index_cache,
        delta_cache,
        events_tx,
        progress_tx,
        agent,
        active: Mutex::new(ActiveRepo {
            repo: canonical_default.clone(),
            phase: "manifest_verification".to_string(),
            ready: false,
            error: None,
            warmup_token: 0,
            watcher: None,
            progress: None,
        }),
        model_cache: Arc::new(Mutex::new(HashMap::new())),
    });

    activate_repo(state.clone(), &canonical_default).await?;

    let mut app = Router::new()
        .route("/api/health", get(handle_health))
        .route("/api/repo/load", post(handle_repo_load))
        .route("/api/branches", get(handle_branches))
        .route("/api/delta", get(handle_delta))
        .route("/api/neighborhood", get(handle_neighborhood))
        .route("/api/file-lines", get(handle_file_lines))
        .route(
            "/api/index/repos",
            get(handle_index_repos_list).delete(handle_index_repos_delete),
        )
        .route("/api/events", get(handle_events))
        .route("/api/agent/state", get(handle_agent_state))
        .route("/api/agent/prompt", post(handle_agent_prompt))
        .route("/api/agent/stop", post(handle_agent_stop))
        .route("/api/agent/revert", post(handle_agent_revert))
        .route("/api/agent/reset", post(handle_agent_reset))
        .route(
            "/api/agent/sessions",
            get(handle_agent_sessions_list),
        )
        .route(
            "/api/agent/sessions/{id}",
            delete(handle_agent_session_delete),
        )
        .route(
            "/api/agent/sessions/{id}/load",
            post(handle_agent_session_load),
        )
        .route(
            "/api/agent/settings",
            get(handle_agent_settings_get).put(handle_agent_settings_put),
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
        .route("/api/agent/models", get(handle_agent_models))
        .with_state(state);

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
    Ok((listener, bound_port, app))
}

async fn activate_repo(state: Arc<AppState>, requested: &Path) -> Result<PathBuf> {
    let canonical = topos_core::canonical_git_repo(requested)?;
    let token = {
        let mut active = state
            .active
            .lock()
            .map_err(|_| anyhow::anyhow!("active repo mutex poisoned"))?;
        active.warmup_token = active.warmup_token.wrapping_add(1);
        // Dropping the previous watcher stops watching the old repo immediately.
        active.watcher = None;
        active.repo = canonical.clone();
        active.phase = "manifest_verification".to_string();
        active.ready = false;
        active.error = None;
        active.progress = None;
        active.warmup_token
    };
    if let Ok(mut cache) = state.delta_cache.lock() {
        cache.key = None;
        cache.delta = None;
        cache.enriched = false;
    }
    // Repo load clears active session binding / stops any in-flight agent run.
    state.agent.reset();
    if let Ok(mut cache) = state.index_cache.lock() {
        cache.require_hash_verification(&canonical);
    }

    let watcher = spawn_repo_watcher(state.clone(), &canonical, token);
    if let Ok(mut active) = state.active.lock()
        && active.warmup_token == token
        && active.repo == canonical
    {
        active.watcher = watcher;
    }
    spawn_warmup(state.clone(), canonical.clone(), token);
    Ok(canonical)
}

fn is_current_active(state: &AppState, repo: &Path, token: u64) -> bool {
    state
        .active
        .lock()
        .is_ok_and(|active| active.warmup_token == token && active.repo == repo)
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
        && active.repo == repo
        && token.is_none_or(|token| active.warmup_token == token)
    {
        active.progress = Some(payload.clone());
    }
    let _ = state.progress_tx.send(payload);
}

fn fail_warmup(state: &Arc<AppState>, repo: &Path, token: u64, message: String) {
    eprintln!(
        "topos: snapshot warmup failed for {}: {message}",
        repo.display()
    );
    if let Ok(mut active) = state.active.lock()
        && active.warmup_token == token
        && active.repo == repo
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
        let verify = tokio::task::spawn_blocking(move || -> Result<topos_core::IndexBatchStatus> {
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
                    move || -> Result<topos_core::IndexBatchStatus> {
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
        let head_resolved = tokio::task::spawn_blocking(move || topos_core::git::resolve_sha(&repo_c, "HEAD"))
            .await;
        if !is_current_active(&state, &repo, token) {
            return;
        }
        if let Err(e) = head_resolved {
            fail_warmup(&state, &repo, token, format!("HEAD resolution join error: {e}"));
            return;
        }

        let became_ready = if let Ok(mut active) = state.active.lock() {
            if active.warmup_token == token && active.repo == repo {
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

fn is_mutating_event(ev: &NotifyEvent) -> bool {
    matches!(
        ev.kind,
        EventKind::Create(_)
            | EventKind::Remove(_)
            | EventKind::Modify(ModifyKind::Data(_) | ModifyKind::Name(_) | ModifyKind::Any)
    )
}

fn spawn_repo_watcher(
    state: Arc<AppState>,
    repo: &Path,
    token: u64,
) -> Option<RecommendedWatcher> {
    let repo = topos_core::canonical_git_repo(repo).ok()?;
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Vec<PathBuf>>();
    let mut watcher = recommended_watcher(
        move |res: notify_debouncer_mini::notify::Result<NotifyEvent>| {
            let Ok(ev) = res else { return };
            if is_mutating_event(&ev) && !ev.paths.is_empty() {
                let _ = tx.send(ev.paths);
            }
        },
    )
    .ok()?;

    if watch_relevant_dirs(&mut watcher, &repo).is_err() {
        return None;
    }

    let repo_label = repo.to_string_lossy().to_string();
    tokio::spawn(async move {
        const IDLE_DEBOUNCE: Duration = Duration::from_millis(400);
        const MAX_BURST_WAIT: Duration = Duration::from_millis(1500);

        while let Some(first) = rx.recv().await {
            let burst_start = Instant::now();
            let mut last_event_at = burst_start;
            let mut raw_paths: Vec<PathBuf> = first;
            while let Ok(more) = rx.try_recv() {
                raw_paths.extend(more);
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
                        raw_paths.extend(more);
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
            let classifier = topos_core::FileClassifier::new(&repo);
            let mut relevant: BTreeSet<String> = BTreeSet::new();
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
                if topos_core::is_structural_path(&rel) {
                    relevant.insert(rel);
                } else if rel.starts_with(".git/") {
                    continue;
                } else if classifier.is_supported(&rel)
                    || classifier.is_supported_path_ignoring_existence(&rel)
                {
                    relevant.insert(rel);
                }
            }
            if relevant.is_empty() {
                continue;
            }

            let state_c = state.clone();
            let repo_c = repo.clone();
            let paths: Vec<String> = relevant.into_iter().collect();
            let sync_res = tokio::task::spawn_blocking(move || -> Result<()> {
                let mut cache = state_c
                    .index_cache
                    .lock()
                    .map_err(|_| anyhow::anyhow!("index cache poisoned"))?;
                cache.sync_paths(&repo_c, &paths)?;
                Ok(())
            })
            .await;
            if matches!(sync_res, Ok(Ok(()))) {
                if !is_current_active(&state, &repo, token) {
                    return;
                }
                if let Ok(mut cache) = state.delta_cache.lock() {
                    cache.key = None;
                    cache.delta = None;
                    cache.enriched = false;
                }
                let _ = state.events_tx.send(DeltaUpdatedPayload { repo: repo_label.clone() });
            }
        }
    });

    Some(watcher)
}

fn watch_relevant_dirs(
    watcher: &mut dyn Watcher,
    root: &Path,
) -> notify_debouncer_mini::notify::Result<()> {
    let classifier = topos_core::FileClassifier::new(root);
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        watcher.watch(&dir, RecursiveMode::NonRecursive)?;
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if !path.is_dir() {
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
            state.default_repo.clone(),
            false,
            "error".to_string(),
            Some("active repo mutex poisoned".to_string()),
            None,
        ),
    };
    let generation = state
        .index_cache
        .lock()
        .ok()
        .and_then(|cache| cache.working_generation(&repo));
    let repo = repo.to_string_lossy().to_string();
    json!({
        "repo": repo,
        "active_repo": repo,
        "ready": ready,
        "phase": phase,
        "error": error,
        "working_generation": generation,
        "warmup": progress,
        "readiness": {
            "repo": repo,
            "ready": ready,
            "phase": phase,
            "error": error,
            "working_generation": generation,
        }
    })
}

fn active_repo_path(state: &AppState) -> PathBuf {
    state
        .active
        .lock()
        .map(|active| active.repo.clone())
        .unwrap_or_else(|_| state.default_repo.clone())
}

fn requested_repo_from_params(state: &AppState, params: &HashMap<String, String>) -> PathBuf {
    params
        .get("repo")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| active_repo_path(state))
}

fn require_active_repo(state: &AppState, requested: &Path) -> Result<PathBuf, Response> {
    let canonical = std::fs::canonicalize(requested).unwrap_or_else(|_| requested.to_path_buf());
    let active = state
        .active
        .lock()
        .map_err(|_| json_error_status(StatusCode::INTERNAL_SERVER_ERROR, "active repo mutex poisoned"))?;
    if canonical != active.repo {
        return Err(json_error_status(
            StatusCode::CONFLICT,
            &format!("repo not loaded/active: {}", requested.display()),
        ));
    }
    Ok(active.repo.clone())
}

fn require_ready_active(state: &AppState) -> Result<PathBuf, Response> {
    let repo = active_repo_path(state);
    let active = state
        .active
        .lock()
        .map_err(|_| json_error_status(StatusCode::INTERNAL_SERVER_ERROR, "active repo mutex poisoned"))?;
    if !active.ready {
        return Err(snapshot_not_ready_response(
            &active.repo,
            &active.phase,
            &format!("working snapshot is not ready (phase: {})", active.phase),
        ));
    }
    Ok(repo)
}

fn require_ready_repo(state: &AppState, requested: &Path) -> Result<PathBuf, Response> {
    let canonical = require_active_repo(state, requested)?;
    let active = state
        .active
        .lock()
        .map_err(|_| json_error_status(StatusCode::INTERNAL_SERVER_ERROR, "active repo mutex poisoned"))?;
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
    let active_repo = status.get("repo").cloned();
    if let Some(obj) = status.as_object_mut() {
        obj.insert("status".to_string(), json!("ok"));
        if let Some(repo) = active_repo {
            obj.insert("default_repo".to_string(), repo);
        }
    }
    json_ok(status.to_string())
}

async fn handle_branches(
    State(state): State<Arc<AppState>>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    let requested = requested_repo_from_params(&state, &params);
    let repo = match require_ready_repo(&state, &requested) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    let res = tokio::task::spawn_blocking(move || -> Result<String> {
        let branches = topos_core::list_branches(&repo)?;
        Ok(serde_json::to_string(&json!({ "branches": branches }))?)
    })
    .await
    .map_err(|e| anyhow::anyhow!("task join error: {e}"))
    .and_then(|r| r);

    match res {
        Ok(body) => json_ok(body),
        Err(e) => json_err(e),
    }
}

async fn handle_delta(
    State(state): State<Arc<AppState>>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    let requested = requested_repo_from_params(&state, &params);
    let repo = match require_ready_repo(&state, &requested) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    let base = params
        .get("base")
        .cloned()
        .unwrap_or_else(|| "HEAD".to_string());
    let head = params.get("head").filter(|s| !s.is_empty()).cloned();

    let res = tokio::task::spawn_blocking(move || -> Result<String> {
        let cache_key = (repo.clone(), base.clone(), head.clone());
        if let Ok(dcache) = state.delta_cache.lock()
            && dcache.key.as_ref() == Some(&cache_key)
            && let Some(cached) = &dcache.delta
        {
            return Ok(serde_json::to_string(cached)?);
        }

        // Disk-backed enriched-delta fast path. Only pursued when a prior session cached a
        // complete index on disk, so cold first opens keep taking the fast path below.
        let is_hydrated = state
            .index_cache
            .lock()
            .map_err(|_| anyhow::anyhow!("index cache poisoned"))?
            .hydrate_from_disk(&repo);

        if is_hydrated
            && let Some((base_sha, head_sha)) =
                topos_core::resolve_delta_key(&repo, &base, head.as_deref())
        {
            let mut idx_cache = state
                .index_cache
                .lock()
                .map_err(|_| anyhow::anyhow!("index cache poisoned"))?;
            let cached = idx_cache.get_cached_delta(&repo, &base_sha, head_sha.as_deref())?;

            // Commit-range deltas are content-addressed by both SHAs and need no further
            // validation. Working-tree deltas (`head_sha == None`) must confirm the current
            // worktree still matches the index's last scan: `get_or_refresh` runs a cheap
            // mtime re-scan and invalidates the worktree delta if the working tree changed.
            let served = match head_sha {
                Some(_) => cached,
                None => {
                    let _ = idx_cache.get_or_refresh(&repo)?;
                    idx_cache.get_cached_delta(&repo, &base_sha, None)?
                }
            };

            if let Some(served_delta) = served {
                if let Ok(mut dcache) = state.delta_cache.lock() {
                    dcache.key = Some(cache_key.clone());
                    dcache.delta = Some(served_delta.clone());
                    dcache.enriched = true;
                }
                return Ok(serde_json::to_string(&served_delta)?);
            }
        }

        let is_warm = state
            .index_cache
            .lock()
            .map_err(|_| anyhow::anyhow!("index cache poisoned"))?
            .hydrate_from_disk(&repo);

        let (delta, enriched) = if is_warm {
            let mut delta = state
                .index_cache
                .lock()
                .map_err(|_| anyhow::anyhow!("index cache poisoned"))?
                .compute_delta_unriched_cached(&repo, &base, head.as_deref())?;
            // New/untracked files cannot have unchanged callers. Skip the repository-wide
            // index refresh for those updates so adding files does not trigger a full rescan.
            if topos_core::delta_needs_enrichment(&delta) {
                let mut idx_cache = state
                    .index_cache
                    .lock()
                    .map_err(|_| anyhow::anyhow!("index cache poisoned"))?;
                if head.is_none()
                    && base == "HEAD"
                    && let Some(index) = idx_cache.get_cached_index(&repo)
                {
                    index.enrich_cached_delta(&mut delta);
                } else {
                    let index = idx_cache.get_or_refresh(&repo)?;
                    index.enrich_cached_delta(&mut delta);
                }
            }
            (delta, true)
        } else {
            return Err(anyhow::anyhow!(
                "working snapshot context index is not complete; retry after warmup finishes"
            ));
        };

        // Persist the *enriched* delta so future opens with an unchanged tree serve it
        // directly from disk without re-parsing or re-enriching.
        if enriched
            && let Some((base_sha, head_sha)) =
                topos_core::resolve_delta_key(&repo, &base, head.as_deref())
            && let Ok(mut idx_cache) = state.index_cache.lock()
        {
            let _ = idx_cache.store_delta(
                &repo,
                &base_sha,
                head_sha.as_deref(),
                &base,
                head.as_deref(),
                &delta,
            );
        }

        let body = serde_json::to_string(&delta)?;
        if let Ok(mut dcache) = state.delta_cache.lock() {
            dcache.key = Some(cache_key);
            dcache.delta = Some(delta);
            dcache.enriched = enriched;
        }
        Ok(body)
    })
    .await
    .map_err(|e| anyhow::anyhow!("task join error: {e}"))
    .and_then(|r| r);

    match res {
        Ok(body) => json_ok(body),
        Err(e) => json_err(e),
    }
}

async fn handle_neighborhood(
    State(state): State<Arc<AppState>>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    let requested = requested_repo_from_params(&state, &params);
    let repo = match require_ready_repo(&state, &requested) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    let base = params
        .get("base")
        .cloned()
        .unwrap_or_else(|| "HEAD".to_string());
    let head = params.get("head").filter(|s| !s.is_empty()).cloned();
    let Some(node_id) = params.get("node_id").cloned() else {
        return json_err(anyhow::anyhow!("missing node_id"));
    };
    let direction = params
        .get("direction")
        .cloned()
        .unwrap_or_else(|| "both".to_string());

    let res = tokio::task::spawn_blocking(move || -> Result<String> {
        let req_key = (repo.clone(), base.clone(), head.clone());
        if let Ok(dcache) = state.delta_cache.lock()
            && dcache.key.as_ref() == Some(&req_key)
            && let Some(delta) = dcache.delta.as_ref()
        {
            let r = topos_core::get_neighborhood(delta, &repo, &node_id, &direction)?;
            return Ok(serde_json::to_string(&r)?);
        }

        let mut delta = topos_core::compute_delta_unriched(&repo, &base, head.as_deref())?;
        if topos_core::delta_needs_enrichment(&delta) {
            let mut idx_cache = state
                .index_cache
                .lock()
                .map_err(|_| anyhow::anyhow!("index cache poisoned"))?;
            let index = idx_cache.get_or_refresh(&repo)?;
            index.enrich_cached_delta(&mut delta);
        }
        let r = topos_core::get_neighborhood(&delta, &repo, &node_id, &direction)?;
        if let Ok(mut dcache) = state.delta_cache.lock() {
            dcache.key = Some(req_key);
            dcache.delta = Some(delta);
            dcache.enriched = true;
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

async fn handle_file_lines(
    State(state): State<Arc<AppState>>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    let requested = requested_repo_from_params(&state, &params);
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

    let res = tokio::task::spawn_blocking(move || -> Result<String> {
        let lines = topos_core::read_file_lines(&repo, &file, start, end, git_ref.as_deref())?;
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

    Sse::new(delta_stream.merge(agent_stream).merge(progress_stream))
        .keep_alive(KeepAlive::default())
}

#[derive(Debug, Deserialize)]
struct AgentPromptRequest {
    #[serde(default)]
    repo: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    model_provider_id: Option<String>,
    prompt: String,
    #[serde(default)]
    api_key: Option<String>,
    #[serde(default)]
    base_url: Option<String>,
    #[serde(default)]
    inject_repo_outline: Option<bool>,
    #[serde(default)]
    max_outline_lines: Option<usize>,
    #[serde(default)]
    max_turns: Option<usize>,
    #[serde(default)]
    client_send_at_ms: Option<i64>,
}

async fn handle_agent_state(State(state): State<Arc<AppState>>) -> Response {
    match state.agent.snapshot() {
        Some(snap) => serialize_json(&json!({ "session": snap })),
        None => json_ok(json!({ "session": null }).to_string()),
    }
}

async fn handle_agent_prompt(
    State(state): State<Arc<AppState>>,
    Json(req): Json<AgentPromptRequest>,
) -> Response {
    let requested = req
        .repo
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| active_repo_path(&state));
    let repo = match require_ready_repo(&state, &requested) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    let model = req
        .model
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or("anthropic/claude-sonnet-4.5")
        .to_string();

    let config = topos_agent::AgentConfig {
        repo,
        model,
        model_provider_id: req.model_provider_id,
        api_key: req.api_key,
        base_url: req.base_url,
        inject_repo_outline: req.inject_repo_outline.unwrap_or(true),
        max_outline_lines: req.max_outline_lines.unwrap_or(120),
        max_turns: req.max_turns,
        client_send_at_ms: req.client_send_at_ms,
    };

    match state.agent.start_prompt(config, req.prompt) {
        Ok(snap) => serialize_json(&json!({ "session": snap })),
        Err(e) => json_err(e),
    }
}

async fn handle_agent_stop(State(state): State<Arc<AppState>>) -> Response {
    if let Err(resp) = require_ready_active(&state) {
        return resp;
    }
    let stopped = state.agent.stop();
    json_ok(json!({ "stopped": stopped }).to_string())
}

async fn handle_agent_revert(State(state): State<Arc<AppState>>) -> Response {
    if let Err(resp) = require_ready_active(&state) {
        return resp;
    }
    let agent = state.agent.clone();
    let res = tokio::task::spawn_blocking(move || agent.revert())
        .await
        .map_err(|e| anyhow::anyhow!("task join error: {e}"))
        .and_then(|r| r);

    match res {
        Ok(sha) => json_ok(json!({ "sha": sha }).to_string()),
        Err(e) => json_err(e),
    }
}

async fn handle_agent_reset(State(state): State<Arc<AppState>>) -> Response {
    if let Err(resp) = require_ready_active(&state) {
        return resp;
    }
    state.agent.reset();
    json_ok(json!({ "reset": true }).to_string())
}

#[derive(Debug, Deserialize)]
struct SessionsQuery {
    #[serde(default)]
    repo: Option<String>,
}

async fn handle_agent_sessions_list(
    State(state): State<Arc<AppState>>,
    Query(q): Query<SessionsQuery>,
) -> Response {
    let repo = q
        .repo
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| active_repo_path(&state));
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

async fn handle_agent_settings_get(State(state): State<Arc<AppState>>) -> Response {
    let summary_model = state
        .agent
        .store()
        .and_then(|s| {
            s.get_setting(topos_agent::store::SETTING_SUMMARY_MODEL)
                .ok()
        })
        .flatten();
    json_ok(json!({ "summary_model": summary_model }).to_string())
}

#[derive(Debug, Deserialize)]
struct UpdateAgentSettingsRequest {
    #[serde(default)]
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
        topos_agent::store::SETTING_SUMMARY_MODEL,
        req.summary_model.as_deref(),
    ) {
        return json_err(e);
    }
    let summary_model = store
        .get_setting(topos_agent::store::SETTING_SUMMARY_MODEL)
        .ok()
        .flatten();
    json_ok(json!({ "summary_model": summary_model }).to_string())
}

async fn handle_agent_model_providers_list(State(state): State<Arc<AppState>>) -> Response {
    let Some(store) = state.agent.store() else {
        return json_ok(
            json!({
                "model_providers": [],
                "env_fallback_available": topos_agent::store::env_openrouter_key_available(),
            })
            .to_string(),
        );
    };
    match store.list_model_providers() {
        Ok(model_providers) => json_ok(
            json!({
                "model_providers": model_providers,
                "env_fallback_available": topos_agent::store::env_openrouter_key_available(),
            })
            .to_string(),
        ),
        Err(e) => json_err(e),
    }
}

async fn handle_agent_model_providers_upsert(
    State(state): State<Arc<AppState>>,
    Json(input): Json<topos_agent::UpsertModelProviderInput>,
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
    Json(input): Json<topos_agent::UpsertSearchProviderInput>,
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
    #[serde(default)]
    provider: Option<String>,
    #[serde(default)]
    model_provider_id: Option<String>,
    #[serde(default)]
    search_provider_id: Option<String>,
    #[serde(default)]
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
            topos_agent::store::DEFAULT_OPENROUTER_BASE_URL.to_string(),
            std::env::var("OPENROUTER_API_KEY")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
        ),
    };

    let provider_str = query
        .provider
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&resolved_provider);
    let provider_kind = match topos_agent::provider::ProviderKind::from_str(provider_str) {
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

    let models = match topos_agent::provider::fetch_models(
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

    if let Ok(mut dcache) = state.delta_cache.lock()
        && let Some((cached_repo, _, _)) = &dcache.key
    {
        let canonical = std::fs::canonicalize(cached_repo).unwrap_or_else(|_| cached_repo.clone());
        if canonical.to_string_lossy().as_ref() == repo_key
            || cached_repo.to_string_lossy().as_ref() == repo_key
        {
            dcache.key = None;
            dcache.delta = None;
            dcache.enriched = false;
        }
    }

    json_ok(json!({ "deleted": true, "repo_key": repo_key }).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::to_bytes;
    use std::process::Command;

    fn init_temp_repo(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "topos_server_{label}_{}_{}",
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
            &["config", "user.email", "test@topos.dev"][..],
            &["config", "user.name", "Topos Test"][..],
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
        let index_cache = Arc::new(Mutex::new(topos_core::RepoIndexCache::new()));
        let (events_tx, _) = broadcast::channel(16);
        let (progress_tx, _) = broadcast::channel(16);
        let agent = Arc::new(topos_agent::AgentRuntime::with_store(
            index_cache.clone(),
            None,
        ));
        Arc::new(AppState {
            default_repo: repo.clone(),
            index_cache,
            delta_cache: Arc::new(Mutex::new(DeltaCache::default())),
            events_tx,
            progress_tx,
            agent,
            active: Mutex::new(ActiveRepo {
                repo,
                phase: phase.to_string(),
                ready,
                error: None,
                warmup_token: 0,
                watcher: None,
                progress: None,
            }),
            model_cache: Arc::new(Mutex::new(HashMap::new())),
        })
    }

    async fn response_json(resp: Response) -> serde_json::Value {
        let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        serde_json::from_slice(&bytes).unwrap()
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
        assert_eq!(response_json(resp).await["error_code"], "snapshot_not_ready");

        let mut hood_params = params.clone();
        hood_params.insert("node_id".to_string(), "n1".to_string());
        let resp = handle_neighborhood(State(state.clone()), Query(hood_params)).await;
        assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(response_json(resp).await["error_code"], "snapshot_not_ready");

        let resp = handle_agent_prompt(
            State(state.clone()),
            Json(AgentPromptRequest {
                repo: Some(repo_str.clone()),
                model: None,
                model_provider_id: None,
                prompt: "hi".to_string(),
                api_key: None,
                base_url: None,
                inject_repo_outline: None,
                max_outline_lines: None,
                max_turns: None,
                client_send_at_ms: None,
            }),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(response_json(resp).await["error_code"], "snapshot_not_ready");

        for resp in [
            handle_agent_stop(State(state.clone())).await,
            handle_agent_revert(State(state.clone())).await,
            handle_agent_reset(State(state.clone())).await,
            handle_agent_session_load(State(state.clone()), AxumPath("s".to_string())).await,
            handle_agent_session_delete(State(state.clone()), AxumPath("s".to_string())).await,
        ] {
            assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
            assert_eq!(response_json(resp).await["error_code"], "snapshot_not_ready");
        }

        // Allowed endpoints still work while readiness is false.
        let health = handle_health(State(state.clone())).await;
        assert_eq!(health.status(), StatusCode::OK);
        let health_body = response_json(health).await;
        assert_eq!(health_body["ready"], false);
        assert_eq!(health_body["phase"], "manifest_verification");
        assert_eq!(health_body["active_repo"], repo_str);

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
            assert_eq!(active.repo, repo2);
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
        assert!(body["error"]
            .as_str()
            .is_some_and(|m| m.contains("repo not loaded/active")));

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
        assert!(phases.contains(&"manifest_verification".to_string()), "{phases:?}");
        assert!(phases.contains(&"context_build".to_string()), "{phases:?}");
        assert!(phases.contains(&"head_resolution".to_string()), "{phases:?}");
        assert!(phases.contains(&"ready".to_string()), "{phases:?}");
        assert!(state.active.lock().unwrap().ready);
        let _ = std::fs::remove_dir_all(&repo);
    }
}
