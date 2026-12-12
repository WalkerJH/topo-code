use anyhow::Result;
use axum::Router;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use notify_debouncer_mini::notify::RecursiveMode;
use notify_debouncer_mini::{DebounceEventResult, new_debouncer};
use serde::Serialize;
use serde_json::json;
use std::collections::HashMap;
use std::convert::Infallible;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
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
}

#[derive(Debug, Clone, Serialize)]
struct DeltaUpdatedPayload {
    repo: String,
}

struct AppState {
    default_repo: PathBuf,
    index_cache: Mutex<topos_core::RepoIndexCache>,
    delta_cache: Mutex<DeltaCache>,
    events_tx: broadcast::Sender<DeltaUpdatedPayload>,
}

/// Runs an async HTTP + SSE server for the Topo Code Inspector & Harness UI (with CORS enabled).
/// Optionally serves built static UI assets if `dist_dir` is provided.
pub fn run_http_server(
    default_repo: PathBuf,
    port: u16,
    dist_dir: Option<PathBuf>,
) -> Result<()> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    rt.block_on(serve_async(default_repo, port, dist_dir))
}

async fn serve_async(
    default_repo: PathBuf,
    port: u16,
    dist_dir: Option<PathBuf>,
) -> Result<()> {
    let (events_tx, _) = broadcast::channel::<DeltaUpdatedPayload>(64);
    let state = Arc::new(AppState {
        default_repo: default_repo.clone(),
        index_cache: Mutex::new(topos_core::RepoIndexCache::new()),
        delta_cache: Mutex::new(DeltaCache::default()),
        events_tx,
    });

    // Keep the file watcher alive for the lifetime of the server.
    let _watcher = spawn_repo_watcher(state.clone(), &default_repo);

    let mut app = Router::new()
        .route("/api/health", get(handle_health))
        .route("/api/branches", get(handle_branches))
        .route("/api/delta", get(handle_delta))
        .route("/api/neighborhood", get(handle_neighborhood))
        .route("/api/file-lines", get(handle_file_lines))
        .route("/api/events", get(handle_events))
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
    eprintln!("topos server listening on http://{addr}");
    axum::serve(listener, app).await?;
    Ok(())
}

fn spawn_repo_watcher(
    state: Arc<AppState>,
    repo: &Path,
) -> Option<notify_debouncer_mini::Debouncer<notify_debouncer_mini::notify::RecommendedWatcher>> {
    let repo_label = repo.to_string_lossy().to_string();
    let mut debouncer = new_debouncer(
        Duration::from_millis(120),
        move |res: DebounceEventResult| {
            let Ok(events) = res else { return };
            let relevant = events.iter().any(|ev| !should_ignore_path(&ev.path));
            if !relevant {
                return;
            }
            if let Ok(mut cache) = state.delta_cache.lock() {
                cache.key = None;
                cache.delta = None;
            }
            let _ = state.events_tx.send(DeltaUpdatedPayload {
                repo: repo_label.clone(),
            });
        },
    )
    .ok()?;

    if debouncer
        .watcher()
        .watch(repo, RecursiveMode::Recursive)
        .is_err()
    {
        return None;
    }

    Some(debouncer)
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
    (
        StatusCode::OK,
        [("Content-Type", "application/json")],
        body,
    )
        .into_response()
}

fn json_err(err: anyhow::Error) -> Response {
    (
        StatusCode::BAD_REQUEST,
        [("Content-Type", "application/json")],
        json!({ "error": err.to_string() }).to_string(),
    )
        .into_response()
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

    let res = tokio::task::spawn_blocking(move || -> Result<String> {
        let delta = {
            let mut idx_cache = state
                .index_cache
                .lock()
                .map_err(|_| anyhow::anyhow!("index cache poisoned"))?;
            let index = idx_cache.get_or_refresh(&repo)?;
            topos_core::compute_delta_with_index(&repo, &base, head.as_deref(), index)?
        };
        let body = serde_json::to_string(&delta)?;
        if let Ok(mut dcache) = state.delta_cache.lock() {
            dcache.key = Some((repo, base, head));
            dcache.delta = Some(delta);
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

        let delta = {
            let mut idx_cache = state
                .index_cache
                .lock()
                .map_err(|_| anyhow::anyhow!("index cache poisoned"))?;
            let index = idx_cache.get_or_refresh(&repo)?;
            topos_core::compute_delta_with_index(&repo, &base, head.as_deref(), index)?
        };
        let r = topos_core::get_neighborhood(&delta, &repo, &node_id, &direction)?;
        if let Ok(mut dcache) = state.delta_cache.lock() {
            dcache.key = Some(req_key);
            dcache.delta = Some(delta);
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
    let rx = state.events_tx.subscribe();
    let stream = BroadcastStream::new(rx).filter_map(|msg| match msg {
        Ok(payload) => {
            let data = serde_json::to_string(&payload).unwrap_or_else(|_| "{}".to_string());
            Some(Ok(Event::default().event("delta_updated").data(data)))
        }
        Err(_) => None,
    });

    Sse::new(stream).keep_alive(KeepAlive::default())
}
