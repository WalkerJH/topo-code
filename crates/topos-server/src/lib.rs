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
use std::collections::{HashMap, HashSet};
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
    last_sink_at: Option<Instant>,
}

#[derive(Debug, Clone, Serialize)]
struct DeltaUpdatedPayload {
    repo: String,
}

#[derive(Debug, Clone, Serialize)]
struct IndexProgressPayload {
    repo: String,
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

struct AppState {
    default_repo: PathBuf,
    index_cache: Arc<Mutex<topos_core::RepoIndexCache>>,
    delta_cache: Arc<Mutex<DeltaCache>>,
    warming_repos: Arc<Mutex<HashSet<PathBuf>>>,
    events_tx: broadcast::Sender<DeltaUpdatedPayload>,
    progress_tx: broadcast::Sender<IndexProgressPayload>,
    agent: Arc<topos_agent::AgentRuntime>,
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
    let (listener, bound_port, app, watcher) = prepare_server(default_repo, port, dist_dir).await?;
    let handle = tokio::spawn(async move {
        let _watcher = watcher;
        axum::serve(listener, app).await?;
        Ok(())
    });
    Ok((bound_port, handle))
}

async fn serve_async(default_repo: PathBuf, port: u16, dist_dir: Option<PathBuf>) -> Result<()> {
    let (listener, bound_port, app, _watcher) =
        prepare_server(default_repo, port, dist_dir).await?;
    eprintln!("topos server listening on http://127.0.0.1:{bound_port}");
    axum::serve(listener, app).await?;
    Ok(())
}

async fn prepare_server(
    default_repo: PathBuf,
    port: u16,
    dist_dir: Option<PathBuf>,
) -> Result<(
    tokio::net::TcpListener,
    u16,
    Router,
    Option<RecommendedWatcher>,
)> {
    let (events_tx, _) = broadcast::channel::<DeltaUpdatedPayload>(64);
    let (progress_tx, _) = broadcast::channel::<IndexProgressPayload>(64);
    let index_cache = Arc::new(Mutex::new(topos_core::RepoIndexCache::open_default()));
    let delta_cache = Arc::new(Mutex::new(DeltaCache::default()));

    let delta_cache_for_sink = delta_cache.clone();
    let events_tx_for_sink = events_tx.clone();
    let delta_sink: topos_agent::session::DeltaSink = Arc::new(move |repo, delta| {
        if let Ok(mut dcache) = delta_cache_for_sink.lock() {
            dcache.key = Some((repo.to_path_buf(), "HEAD".to_string(), None));
            dcache.delta = Some(delta);
            dcache.enriched = true;
            dcache.last_sink_at = Some(Instant::now());
        }
        let _ = events_tx_for_sink.send(DeltaUpdatedPayload {
            repo: repo.to_string_lossy().to_string(),
        });
    });

    let agent = Arc::new(topos_agent::AgentRuntime::new(
        index_cache.clone(),
        Some(delta_sink),
    ));

    let state = Arc::new(AppState {
        default_repo: default_repo.clone(),
        index_cache,
        delta_cache,
        warming_repos: Arc::new(Mutex::new(HashSet::new())),
        events_tx,
        progress_tx,
        agent,
        model_cache: Arc::new(Mutex::new(HashMap::new())),
    });

    // Keep the file watcher alive for the lifetime of the server.
    let _watcher = spawn_repo_watcher(state.clone(), &default_repo);

    let mut app = Router::new()
        .route("/api/health", get(handle_health))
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
    Ok((listener, bound_port, app, _watcher))
}

fn is_mutating_event(ev: &NotifyEvent) -> bool {
    let mutating_kind = matches!(
        ev.kind,
        EventKind::Create(_)
            | EventKind::Remove(_)
            | EventKind::Modify(ModifyKind::Data(_) | ModifyKind::Name(_) | ModifyKind::Any)
    );
    mutating_kind && ev.paths.iter().any(|p| !should_ignore_path(p))
}

fn spawn_repo_watcher(state: Arc<AppState>, repo: &Path) -> Option<RecommendedWatcher> {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<()>();
    let mut watcher = recommended_watcher(
        move |res: notify_debouncer_mini::notify::Result<NotifyEvent>| {
            let Ok(ev) = res else { return };
            if is_mutating_event(&ev) {
                let _ = tx.send(());
            }
        },
    )
    .ok()?;

    if watch_non_ignored_dirs(&mut watcher, repo).is_err() {
        return None;
    }

    let repo_label = repo.to_string_lossy().to_string();
    tokio::spawn(async move {
        const IDLE_DEBOUNCE: Duration = Duration::from_millis(400);
        const MAX_BURST_WAIT: Duration = Duration::from_millis(1500);
        const SINK_GRACE: Duration = Duration::from_millis(200);

        while rx.recv().await.is_some() {
            let burst_start = Instant::now();
            let mut last_event_at = burst_start;
            while rx.try_recv().is_ok() {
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
                        if msg.is_none() {
                            return;
                        }
                        last_event_at = Instant::now();
                        while rx.try_recv().is_ok() {
                            last_event_at = Instant::now();
                        }
                    }
                    _ = tokio::time::sleep(wait_for) => {
                        break;
                    }
                }
            }

            // Agent edits are also seen by the watcher. Wait for an in-flight mutation + hook
            // to publish via the delta sink before deciding whether this event is external.
            let mutation_started = Instant::now();
            while state.agent.has_pending_mutation()
                && mutation_started.elapsed() < Duration::from_secs(10)
            {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }

            let suppressed = if let Ok(mut cache) = state.delta_cache.lock() {
                let from_recent_sink = cache
                    .last_sink_at
                    .is_some_and(|sink_at| last_event_at <= sink_at + SINK_GRACE);
                if from_recent_sink {
                    true
                } else {
                    cache.key = None;
                    cache.delta = None;
                    cache.enriched = false;
                    false
                }
            } else {
                false
            };

            if !suppressed {
                let _ = state.events_tx.send(DeltaUpdatedPayload {
                    repo: repo_label.clone(),
                });
            }
        }
    });

    Some(watcher)
}

fn watch_non_ignored_dirs(
    watcher: &mut dyn Watcher,
    root: &Path,
) -> notify_debouncer_mini::notify::Result<()> {
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if should_ignore_path(&dir) {
            continue;
        }
        watcher.watch(&dir, RecursiveMode::NonRecursive)?;
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() && !should_ignore_path(&path) {
                    stack.push(path);
                }
            }
        }
    }
    Ok(())
}

fn should_ignore_path(path: &Path) -> bool {
    path.components().any(|c| {
        matches!(
            c.as_os_str().to_str(),
            Some(".git" | "target" | "node_modules" | "dist")
        )
    })
}

fn resolve_repo(params: &HashMap<String, String>, default_repo: &Path) -> PathBuf {
    params
        .get("repo")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| default_repo.to_path_buf())
}

fn json_ok(body: String) -> Response {
    (StatusCode::OK, [("Content-Type", "application/json")], body).into_response()
}

fn json_err(err: anyhow::Error) -> Response {
    (
        StatusCode::BAD_REQUEST,
        [("Content-Type", "application/json")],
        json!({ "error": err.to_string() }).to_string(),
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

async fn handle_health(State(state): State<Arc<AppState>>) -> Response {
    json_ok(
        json!({
            "status": "ok",
            "default_repo": state.default_repo.to_string_lossy()
        })
        .to_string(),
    )
}

async fn handle_branches(
    State(state): State<Arc<AppState>>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    let repo = resolve_repo(&params, &state.default_repo);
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
    let repo = resolve_repo(&params, &state.default_repo);
    let base = params
        .get("base")
        .cloned()
        .unwrap_or_else(|| "HEAD".to_string());
    let head = params.get("head").filter(|s| !s.is_empty()).cloned();

    let state_bg = state.clone();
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
            let fast = state
                .index_cache
                .lock()
                .map_err(|_| anyhow::anyhow!("index cache poisoned"))?
                .compute_delta_unriched_cached(&repo, &base, head.as_deref())?;
            spawn_index_warmup(state_bg, repo.clone(), base.clone(), head.clone());
            (fast, false)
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

fn spawn_index_warmup(state: Arc<AppState>, repo: PathBuf, base: String, head: Option<String>) {
    let key = std::fs::canonicalize(&repo).unwrap_or_else(|_| repo.clone());
    if let Ok(mut warming) = state.warming_repos.lock() {
        if !warming.insert(key.clone()) {
            return;
        }
    }

    tokio::spawn(async move {
        const WARMUP_BATCH_SIZE: usize = 16;
        const WARMUP_PACING: Duration = Duration::from_millis(25);
        const PROGRESS_THROTTLE: Duration = Duration::from_millis(200);

        let started_at = Instant::now();
        let repo_label = repo.to_string_lossy().to_string();
        let mut last_emit_at: Option<Instant> = None;
        let mut last_pct: usize = 0;
        let mut final_total: usize = 0;

        loop {
            let state_c = state.clone();
            let repo_c = repo.clone();
            let step =
                tokio::task::spawn_blocking(move || -> Result<topos_core::IndexBatchStatus> {
                    let mut idx_cache = state_c
                        .index_cache
                        .lock()
                        .map_err(|_| anyhow::anyhow!("index cache poisoned"))?;
                    idx_cache.refresh_batch(&repo_c, WARMUP_BATCH_SIZE)
                })
                .await;

            match step {
                Ok(Ok(status)) => {
                    if status.total_files > 0 {
                        final_total = status.total_files;
                        let pct = (status.done_files * 100) / status.total_files;
                        let should_emit = last_emit_at.is_none()
                            || pct >= last_pct + 2
                            || last_emit_at.is_some_and(|t| t.elapsed() >= PROGRESS_THROTTLE);
                        if status.has_more && should_emit {
                            last_emit_at = Some(Instant::now());
                            last_pct = pct;
                            let _ = state.progress_tx.send(IndexProgressPayload {
                                repo: repo_label.clone(),
                                done: status.done_files,
                                total: status.total_files,
                                elapsed_ms: started_at.elapsed().as_millis() as u64,
                                finished: false,
                            });
                        }
                    }
                    if status.has_more {
                        tokio::time::sleep(WARMUP_PACING).await;
                    } else {
                        break;
                    }
                }
                _ => {
                    if let Ok(mut warming) = state.warming_repos.lock() {
                        warming.remove(&key);
                    }
                    return;
                }
            }
        }

        let state_c = state.clone();
        let repo_c = repo.clone();
        let base_c = base.clone();
        let head_c = head.clone();
        let enriched = tokio::task::spawn_blocking(move || -> Result<Option<SystemDelta>> {
            let target_key = (repo_c.clone(), base_c.clone(), head_c.clone());
            let cached_unriched = state_c.delta_cache.lock().ok().and_then(|dcache| {
                if dcache.key.as_ref() == Some(&target_key) {
                    if dcache.enriched {
                        Some(Ok(()))
                    } else {
                        dcache.delta.clone().map(Err)
                    }
                } else {
                    None
                }
            });

            match cached_unriched {
                Some(Ok(())) => Ok(None),
                Some(Err(mut delta)) => {
                    let mut idx_cache = state_c
                        .index_cache
                        .lock()
                        .map_err(|_| anyhow::anyhow!("index cache poisoned"))?;
                    let index = idx_cache.get_or_refresh(&repo_c)?;
                    index.enrich_cached_delta(&mut delta);
                    Ok(Some(delta))
                }
                None => {
                    let mut idx_cache = state_c
                        .index_cache
                        .lock()
                        .map_err(|_| anyhow::anyhow!("index cache poisoned"))?;
                    let index = idx_cache.get_or_refresh(&repo_c)?;
                    let delta = topos_core::compute_delta_with_index(
                        &repo_c,
                        &base_c,
                        head_c.as_deref(),
                        index,
                    )?;
                    Ok(Some(delta))
                }
            }
        })
        .await;

        if let Ok(Ok(Some(delta))) = enriched {
            if let Ok(mut dcache) = state.delta_cache.lock() {
                dcache.key = Some((repo.clone(), base, head));
                dcache.delta = Some(delta);
                dcache.enriched = true;
            }
            let _ = state.events_tx.send(DeltaUpdatedPayload {
                repo: repo_label.clone(),
            });
        }

        if final_total > 0 {
            let _ = state.progress_tx.send(IndexProgressPayload {
                repo: repo_label,
                done: final_total,
                total: final_total,
                elapsed_ms: started_at.elapsed().as_millis() as u64,
                finished: true,
            });
        }

        if let Ok(mut warming) = state.warming_repos.lock() {
            warming.remove(&key);
        }
    });
}

async fn handle_neighborhood(
    State(state): State<Arc<AppState>>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    let repo = resolve_repo(&params, &state.default_repo);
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
    let repo = resolve_repo(&params, &state.default_repo);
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
    let repo = req
        .repo
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| state.default_repo.clone());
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
    let stopped = state.agent.stop();
    json_ok(json!({ "stopped": stopped }).to_string())
}

async fn handle_agent_revert(State(state): State<Arc<AppState>>) -> Response {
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
        .unwrap_or_else(|| state.default_repo.clone());
    match state.agent.list_sessions(&repo) {
        Ok(sessions) => serialize_json(&json!({ "sessions": sessions })),
        Err(e) => json_err(e),
    }
}

async fn handle_agent_session_load(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    match state.agent.load_session(&id) {
        Ok(snap) => serialize_json(&json!({ "session": snap })),
        Err(e) => json_err(e),
    }
}

async fn handle_agent_session_delete(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
) -> Response {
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
