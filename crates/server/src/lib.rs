use anyhow::Result;
use axum::Router;
use axum::extract::{Json, Path as AxumPath, Query, State};
use axum::http::StatusCode;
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
use std::process::Command;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::broadcast;
use tokio_stream::StreamExt;
use tokio_stream::wrappers::BroadcastStream;
use change_model::SystemDelta;
use tower_http::cors::CorsLayer;
use tower_http::services::{ServeDir, ServeFile};

#[derive(Default)]
struct WorktreeDeltaCache {
    /// Keyed by `(canonical repo, head_oid or unborn, working snapshot generation)`.
    key: Option<(PathBuf, Option<String>, u64)>,
    delta: Option<SystemDelta>,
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

#[derive(Debug, Clone, Default, Serialize)]
struct SemanticProgressState {
    pack_id: Option<String>,
    root: Option<String>,
    current: usize,
    total: usize,
    elapsed_ms: u64,
    finished: bool,
}

#[derive(Debug, Clone, Serialize)]
struct SemanticProgressPayload {
    repo: String,
    phase: String,
    pack_id: Option<String>,
    root: Option<String>,
    current: usize,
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

#[derive(Debug, Clone, Default, Serialize)]
struct SemanticRepoState {
    repo: Option<String>,
    /// `syntax_only`, `indexing`, `semantic`, or `error`.
    phase: String,
    last_error: Option<String>,
    last_indexed_at: Option<i64>,
    indexed_packs: Vec<String>,
    targets: Vec<analysis_cache::TargetIndexStatus>,
    progress: Option<SemanticProgressState>,
    job_id: u64,
}

struct AppState {
    index_cache: Arc<Mutex<analysis_cache::RepoIndexCache>>,
    latest_worktree_delta: Arc<Mutex<WorktreeDeltaCache>>,
    events_tx: broadcast::Sender<DeltaUpdatedPayload>,
    progress_tx: broadcast::Sender<IndexProgressPayload>,
    language_packs: Arc<Mutex<analysis_cache::LanguagePackRegistry>>,
    semantic: Arc<Mutex<SemanticRepoState>>,
    semantic_progress_tx: broadcast::Sender<SemanticProgressPayload>,
    agent: Arc<agent::AgentRuntime>,
    active: Mutex<ActiveRepo>,
    model_cache: Arc<Mutex<HashMap<(String, String), ModelCacheEntry>>>,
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

/// Binds the HTTP + SSE server (pass `port = 0` for an ephemeral port) and spawns it
/// on the current Tokio runtime, returning the bound port and server task handle.
pub async fn spawn_server(
    repo: Option<PathBuf>,
    port: u16,
    dist_dir: Option<PathBuf>,
) -> Result<(u16, tokio::task::JoinHandle<Result<()>>)> {
    let (listener, bound_port, app) = prepare_server(repo, port, dist_dir).await?;
    let handle = tokio::spawn(async move {
        axum::serve(listener, app).await?;
        Ok(())
    });
    Ok((bound_port, handle))
}

async fn serve_async(repo: Option<PathBuf>, port: u16, dist_dir: Option<PathBuf>) -> Result<()> {
    let (listener, bound_port, app) = prepare_server(repo, port, dist_dir).await?;
    eprintln!("topo-code server listening on http://127.0.0.1:{bound_port}");
    axum::serve(listener, app).await?;
    Ok(())
}

async fn prepare_server(
    repo: Option<PathBuf>,
    port: u16,
    dist_dir: Option<PathBuf>,
) -> Result<(tokio::net::TcpListener, u16, Router)> {
    code_analysis::init_thread_pool(None);
    let canonical_repo = match repo {
        Some(repo) => Some(repo_git::canonical_git_repo(&repo)?),
        None => None,
    };
    let (events_tx, _) = broadcast::channel::<DeltaUpdatedPayload>(64);
    let (progress_tx, _) = broadcast::channel::<IndexProgressPayload>(64);
    let (semantic_progress_tx, _) = broadcast::channel::<SemanticProgressPayload>(64);
    let index_cache = Arc::new(Mutex::new(analysis_cache::RepoIndexCache::open_default()));
    let latest_worktree_delta = Arc::new(Mutex::new(WorktreeDeltaCache::default()));
    let language_packs = Arc::new(Mutex::new(
        analysis_cache::LanguagePackRegistry::open_default(),
    ));
    let semantic = Arc::new(Mutex::new(SemanticRepoState::default()));
    let agent = Arc::new(agent::AgentRuntime::new(index_cache.clone()));

    let state = Arc::new(AppState {
        index_cache,
        latest_worktree_delta,
        events_tx,
        progress_tx,
        language_packs,
        semantic,
        semantic_progress_tx,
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
    });

    if let Some(repo) = &canonical_repo {
        activate_repo(state.clone(), repo).await?;
    }

    let mut app = Router::new()
        .route("/api/health", get(handle_health))
        .route("/api/repo/load", post(handle_repo_load))
        .route("/api/delta", get(handle_delta))
        .route("/api/neighborhood", get(handle_neighborhood))
        .route("/api/node", get(handle_node_detail))
        .route("/api/file-lines", get(handle_file_lines))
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
    let canonical = repo_git::canonical_git_repo(requested)?;
    let persisted_head = state
        .index_cache
        .lock()
        .ok()
        .and_then(|cache| cache.load_head_identity(&canonical));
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
        active.head_symbolic_ref = persisted_head
            .as_ref()
            .and_then(|h| h.symbolic_ref.clone());
        active.head_fingerprint = persisted_head.as_ref().map(|h| h.fingerprint.clone());
        active.warmup_token
    };
    if let Ok(mut cache) = state.latest_worktree_delta.lock() {
        cache.key = None;
        cache.delta = None;
    }
    if let Ok(mut semantic) = state.semantic.lock() {
        *semantic = SemanticRepoState {
            repo: Some(canonical.to_string_lossy().to_string()),
            phase: "syntax_only".to_string(),
            job_id: semantic.job_id.wrapping_add(1),
            ..Default::default()
        };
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
        let verify = tokio::task::spawn_blocking(move || -> Result<code_analysis::IndexBatchStatus> {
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
        let head_resolved = tokio::task::spawn_blocking(move || {
            repo_git::read_head_identity(&repo_c)
        })
        .await;
        if !is_current_active(&state, &repo, token) {
            return;
        }
        let identity = match head_resolved {
            Ok(Ok(identity)) => identity,
            Ok(Err(e)) => {
                fail_warmup(&state, &repo, token, format!("HEAD resolution failed: {e:#}"));
                return;
            }
            Err(e) => {
                fail_warmup(&state, &repo, token, format!("HEAD resolution join error: {e}"));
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
            spawn_semantic_index(state.clone(), repo.clone(), token, None);
        }
        let _ = repo_label;
    });
}

fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn changed_worktree_paths(repo: &Path) -> Option<Vec<String>> {
    let out = Command::new("git")
        .current_dir(repo)
        .args(["status", "--porcelain"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut paths = Vec::new();
    for line in text.lines() {
        if line.len() <= 3 {
            continue;
        }
        let path_part = line[3..].trim();
        if let Some((_, new_path)) = path_part.split_once(" -> ") {
            paths.push(new_path.trim_matches('"').to_string());
        } else {
            paths.push(path_part.trim_matches('"').to_string());
        }
    }
    Some(paths)
}

fn emit_semantic_progress(
    state: &AppState,
    repo: &Path,
    job_id: u64,
    progress: SemanticProgressState,
    persist: bool,
) {
    let payload = {
        let Ok(mut semantic) = state.semantic.lock() else {
            return;
        };
        if semantic.job_id != job_id {
            return;
        }
        let payload = SemanticProgressPayload {
            repo: repo.to_string_lossy().to_string(),
            phase: semantic.phase.clone(),
            pack_id: progress.pack_id.clone(),
            root: progress.root.clone(),
            current: progress.current,
            total: progress.total,
            elapsed_ms: progress.elapsed_ms,
            finished: progress.finished,
        };
        semantic.progress = persist.then_some(progress);
        payload
    };
    let _ = state.semantic_progress_tx.send(payload);
}

/// Starts a background SCIP indexing pass for `repo` using installed/ready Language Packs.
/// Never blocks the delta path: failures are recorded as non-fatal diagnostics and syntax
/// fidelity remains available.
fn spawn_semantic_index(
    state: Arc<AppState>,
    repo: PathBuf,
    token: u64,
    changed_paths: Option<Vec<String>>,
) {
    if !is_current_active(&state, &repo, token) {
        return;
    }
    let registry_snapshot = match state.language_packs.lock() {
        Ok(registry) => registry.clone(),
        Err(_) => return,
    };
    let response = registry_snapshot.list(Some(&repo));
    let ready_packs: Vec<String> = response
        .packs
        .iter()
        .filter(|pack| {
            pack.installed
                && pack.status == analysis_cache::LanguagePackStatus::Ready
        })
        .map(|pack| pack.id.clone())
        .collect();
    let job_id = {
        let Ok(mut semantic) = state.semantic.lock() else {
            return;
        };
        if semantic.phase == "indexing" {
            return;
        }
        semantic.job_id = semantic.job_id.wrapping_add(1);
        semantic.repo = Some(repo.to_string_lossy().to_string());
        if ready_packs.is_empty() {
            semantic.phase = "syntax_only".to_string();
            semantic.last_error = None;
            semantic.indexed_packs.clear();
            semantic.targets.clear();
            semantic.progress = None;
            let job_id = semantic.job_id;
            drop(semantic);
            emit_semantic_progress(
                &state,
                &repo,
                job_id,
                SemanticProgressState {
                    finished: true,
                    ..Default::default()
                },
                false,
            );
            return;
        }
        semantic.phase = "indexing".to_string();
        semantic.last_error = None;
        semantic.progress = Some(SemanticProgressState::default());
        semantic.job_id
    };
    emit_semantic_progress(
        &state,
        &repo,
        job_id,
        SemanticProgressState::default(),
        true,
    );

    tokio::spawn(async move {
        let started_at = Instant::now();
        let state_c = state.clone();
        let repo_c = repo.clone();
        let mut registry = registry_snapshot;
        let result = tokio::task::spawn_blocking(
            move || -> Result<(Vec<String>, Vec<analysis_cache::TargetIndexStatus>, Option<String>)> {
                let stamp = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or(0);
                let root = registry
                    .data_dir()
                    .join("tmp")
                    .join("scip")
                    .join(format!("{stamp}"));
                let work_out = root.join("work");
                let existing_worktree = state_c
                    .index_cache
                    .lock()
                    .ok()
                    .and_then(|cache| cache.load_scip_snapshot(&repo_c, "worktree").ok().flatten());
                let all_targets = code_analysis::workspace::discover_index_targets(&repo_c);
                let (selected_targets, base_for_merge) = if let Some(existing) = existing_worktree {
                    let changed = changed_paths
                        .filter(|p| !p.is_empty())
                        .or_else(|| changed_worktree_paths(&repo_c));
                    if let Some(changed) = changed
                        && !changed.is_empty()
                    {
                        let filtered =
                            code_analysis::workspace::filter_targets_for_paths(&all_targets, &changed);
                        (filtered, Some(existing))
                    } else {
                        (all_targets, None)
                    }
                } else {
                    (all_targets, None)
                };
                let report = registry.index_targets_with_progress(
                    &repo_c,
                    &work_out,
                    &selected_targets,
                    |progress| {
                        emit_semantic_progress(
                            &state_c,
                            &repo_c,
                            job_id,
                            SemanticProgressState {
                                pack_id: Some(progress.pack_id),
                                root: Some(progress.root),
                                current: progress.current,
                                total: progress.total,
                                elapsed_ms: started_at.elapsed().as_millis() as u64,
                                finished: false,
                            },
                            true,
                        );
                    },
                );
                let mut indexed_packs_set = std::collections::BTreeSet::new();
                if let Some(ref existing) = base_for_merge {
                    for src in &existing.sources {
                        indexed_packs_set.insert(src.pack_id.clone());
                    }
                }
                if !report.indexes.is_empty() {
                    for (source, _) in &report.indexes {
                        indexed_packs_set.insert(source.pack_id.clone());
                    }
                    let delta_snapshot =
                        code_analysis::scip::ScipSnapshot::from_target_indexes(
                            report.indexes,
                            &repo_c,
                        );
                    let snapshot = match base_for_merge {
                        Some(existing) => existing.merge_with(delta_snapshot),
                        None => delta_snapshot,
                    };
                    let mut cache = state_c
                        .index_cache
                        .lock()
                        .map_err(|_| anyhow::anyhow!("index cache poisoned"))?;
                    cache.store_scip_snapshot(&repo_c, "worktree", &snapshot)?;
                    // Populate a base snapshot for HEAD when one is not already stored.
                    if let Ok(identity) = repo_git::read_head_identity(&repo_c)
                        && let Some(oid) = identity.head_oid
                    {
                        let commit_key = format!("commit:{oid}");
                        let already = cache
                            .load_scip_snapshot(&repo_c, &commit_key)
                            .ok()
                            .flatten()
                            .is_some();
                        if !already {
                            let clean = Command::new("git")
                                .current_dir(&repo_c)
                                .args(["status", "--porcelain"])
                                .output()
                                .ok()
                                .is_some_and(|o| o.status.success() && o.stdout.is_empty());
                            if clean {
                                cache.store_scip_snapshot(&repo_c, &commit_key, &snapshot)?;
                            } else {
                                let wt_root = registry
                                    .data_dir()
                                    .join("tmp")
                                    .join("semantic-worktrees");
                                let _ = std::fs::create_dir_all(&wt_root);
                                let wt_path =
                                    wt_root.join(format!("{}-{}", std::process::id(), stamp));
                                let _ = std::fs::remove_dir_all(&wt_path);
                                let added = Command::new("git")
                                    .current_dir(&repo_c)
                                    .args(["worktree", "add", "--detach"])
                                    .arg(&wt_path)
                                    .arg(&oid)
                                    .output()
                                    .ok()
                                    .is_some_and(|o| o.status.success());
                                if added {
                                    let base_out = root.join("base");
                                    let base_report = registry.index_repo(&wt_path, &base_out);
                                    if !base_report.indexes.is_empty() {
                                        let base_snapshot =
                                            code_analysis::scip::ScipSnapshot::from_target_indexes(
                                                base_report.indexes,
                                                &wt_path,
                                            );
                                        cache.store_scip_snapshot(
                                            &repo_c,
                                            &commit_key,
                                            &base_snapshot,
                                        )?;
                                    }
                                    let _ = Command::new("git")
                                        .current_dir(&repo_c)
                                        .args(["worktree", "remove", "--force"])
                                        .arg(&wt_path)
                                        .output();
                                }
                            }
                        }
                    }
                    let _ = std::fs::remove_dir_all(&root);
                }
                let indexed_packs: Vec<String> = indexed_packs_set.into_iter().collect();
                let last_error = report
                    .targets
                    .iter()
                    .rev()
                    .find(|t| t.status == "failed")
                    .and_then(|t| t.error.clone())
                    .or_else(|| {
                        if indexed_packs.is_empty() {
                            Some("No semantic index produced; keeping syntax fallback".to_string())
                        } else {
                            None
                        }
                    });
                Ok((indexed_packs, report.targets, last_error))
            },
        )
        .await;
        if !is_current_active(&state, &repo, token) {
            return;
        }
        match result {
            Ok(Ok((indexed_packs, targets, last_error))) => {
                if let Ok(mut semantic) = state.semantic.lock()
                    && semantic.job_id == job_id
                {
                    semantic.phase = if indexed_packs.is_empty() {
                        "syntax_only".to_string()
                    } else {
                        "semantic".to_string()
                    };
                    semantic.indexed_packs = indexed_packs;
                    semantic.targets = targets;
                    semantic.last_error = last_error;
                    semantic.last_indexed_at = Some(now_unix_secs());
                }
            }
            Ok(Err(e)) => {
                if let Ok(mut semantic) = state.semantic.lock()
                    && semantic.job_id == job_id
                {
                    semantic.phase = "error".to_string();
                    semantic.last_error = Some(format!("{e:#}"));
                }
            }
            Err(e) => {
                if let Ok(mut semantic) = state.semantic.lock()
                    && semantic.job_id == job_id
                {
                    semantic.phase = "error".to_string();
                    semantic.last_error = Some(format!("semantic indexing task error: {e}"));
                }
            }
        }
        emit_semantic_progress(
            &state,
            &repo,
            job_id,
            SemanticProgressState {
                elapsed_ms: started_at.elapsed().as_millis() as u64,
                finished: true,
                ..Default::default()
            },
            false,
        );
        if let Ok(mut cache) = state.latest_worktree_delta.lock() {
            cache.key = None;
            cache.delta = None;
        }
        let _ = state.events_tx.send(DeltaUpdatedPayload {
            repo: repo.to_string_lossy().to_string(),
        });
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
    let mut watcher = recommended_watcher(
        move |res: notify::Result<NotifyEvent>| {
            let Ok(ev) = res else { return };
            if is_mutating_event(&ev)
                && ev
                    .paths
                    .iter()
                    .any(|p| is_ref_metadata_path(p, &git_dir_cb, &common_dir_cb, reftable))
            {
                let _ = tx.send(());
            }
        },
    )
    .ok()?;

    if watcher.watch(&git_dir, RecursiveMode::NonRecursive).is_err() {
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
    let mut watcher = recommended_watcher(
        move |res: notify::Result<NotifyEvent>| {
            let Ok(ev) = res else { return };
            if ev.need_rescan() {
                let _ = tx.send(RepoWatcherMsg::Rescan);
            }
            if is_mutating_event(&ev) && !ev.paths.is_empty() {
                let _ = tx.send(RepoWatcherMsg::Paths(ev.paths));
            }
        },
    )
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
                    let _ = state.events_tx.send(DeltaUpdatedPayload { repo: repo_label.clone() });
                    spawn_semantic_index(state.clone(), repo.clone(), token, None);
                }
                continue;
            }

            let classifier = code_analysis::FileClassifier::new(&repo);
            let mut discovered_files: Vec<PathBuf> = Vec::new();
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
                }
            }
            for path in discovered_files {
                let Ok(rel) = path.strip_prefix(&repo) else {
                    continue;
                };
                let rel = rel.to_string_lossy().replace('\\', "/");
                if code_analysis::is_structural_path(&rel) || classifier.is_supported(&rel) {
                    relevant.insert(rel);
                }
            }
            if relevant.is_empty() {
                continue;
            }

            let state_c = state.clone();
            let repo_c = repo.clone();
            let paths: Vec<String> = relevant.into_iter().collect();
            let paths_for_semantic = paths.clone();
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
                if let Ok(mut cache) = state.latest_worktree_delta.lock() {
                    cache.key = None;
                    cache.delta = None;
                }
                let _ = state.events_tx.send(DeltaUpdatedPayload { repo: repo_label.clone() });
                spawn_semantic_index(
                    state.clone(),
                    repo.clone(),
                    token,
                    Some(paths_for_semantic),
                );
            }
        }
    });

    Some(watcher)
}

fn watch_relevant_dirs(
    watcher: &mut dyn Watcher,
    root: &Path,
) -> notify::Result<()> {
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
        "active_repo": repo_json.clone(),
        "ready": ready,
        "phase": phase,
        "error": error,
        "working_generation": generation,
        "warmup": progress,
        "readiness": {
            "repo": repo_json.clone(),
            "ready": ready,
            "phase": phase,
            "error": error,
            "working_generation": generation,
        }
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
    let active = state
        .active
        .lock()
        .map_err(|_| json_error_status(StatusCode::INTERNAL_SERVER_ERROR, "active repo mutex poisoned"))?;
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
    let active = state
        .active
        .lock()
        .map_err(|_| json_error_status(StatusCode::INTERNAL_SERVER_ERROR, "active repo mutex poisoned"))?;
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

    let state_bg = state.clone();
    let res = tokio::task::spawn_blocking(move || -> Result<String> {
        let mut delta = get_worktree_delta(&state_bg, &repo)?;
        state_bg
            .index_cache
            .lock()
            .map_err(|_| anyhow::anyhow!("index cache poisoned"))?
            .materialize_delta_projections(&repo, &mut delta)?;
        Ok(serde_json::to_string(&delta)?)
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
    let Some(node_id) = params.get("node_id").cloned() else {
        return json_err(anyhow::anyhow!("missing node_id"));
    };
    let direction = params
        .get("direction")
        .cloned()
        .unwrap_or_else(|| "both".to_string());

    let res = tokio::task::spawn_blocking(move || -> Result<String> {
        let delta = get_worktree_delta(&state, &repo)?;
        let mut r = change_analysis::get_neighborhood(&delta, &repo, &node_id, &direction)?;
        if let Some(target) = r.target.as_mut() {
            state
                .index_cache
                .lock()
                .map_err(|_| anyhow::anyhow!("index cache poisoned"))?
                .materialize_node_projection(&repo, target)?;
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

async fn handle_node_detail(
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
            "`base`/`head` parameters are not supported; node detail always compares the working snapshot to current HEAD"
        ));
    }
    let Some(node_id) = params.get("node_id").cloned() else {
        return json_err(anyhow::anyhow!("missing node_id"));
    };
    let res = tokio::task::spawn_blocking(move || -> Result<String> {
        let delta = get_worktree_delta(&state, &repo)?;
        let mut node = change_analysis::find_node(&delta, &node_id)
            .ok_or_else(|| anyhow::anyhow!("node '{node_id}' not found in delta"))?
            .clone();
        state
            .index_cache
            .lock()
            .map_err(|_| anyhow::anyhow!("index cache poisoned"))?
            .materialize_node_projection(&repo, &mut node)?;
        Ok(serde_json::to_string(&node)?)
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
        BroadcastStream::new(state.semantic_progress_tx.subscribe()).filter_map(|msg| match msg {
            Ok(payload) => {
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
    #[serde(default)]
    session_id: Option<String>,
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
    max_turns: Option<usize>,
    #[serde(default)]
    reasoning_effort: Option<String>,
    #[serde(default)]
    client_send_at_ms: Option<i64>,
}

#[derive(Debug, Default, Deserialize)]
struct SessionTargetRequest {
    #[serde(default)]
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
    let session = state.agent.snapshot(target_id);
    let sessions = state.agent.snapshots();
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
    let model = req
        .model
        .as_deref()
        .unwrap_or("")
        .to_string();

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

    match state.agent.start_prompt(req.session_id, config, req.prompt) {
        Ok(snap) => serialize_json(&json!({ "session": snap })),
        Err(e) => json_err(e),
    }
}

fn parse_optional_session_id(
    params: &HashMap<String, String>,
    body: Option<&axum::body::Bytes>,
) -> Option<String> {
    if let Some(id) = params
        .get("session_id")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    {
        return Some(id.to_string());
    }
    if let Some(bytes) = body
        && !bytes.is_empty()
        && let Ok(parsed) = serde_json::from_slice::<SessionTargetRequest>(bytes)
    {
        return parsed
            .session_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
    }
    None
}

async fn handle_agent_stop(
    State(state): State<Arc<AppState>>,
    Query(params): Query<HashMap<String, String>>,
    body: axum::body::Bytes,
) -> Response {
    if let Err(resp) = require_ready_active(&state) {
        return resp;
    }
    let session_id = parse_optional_session_id(&params, Some(&body));
    let stopped = match session_id.as_deref() {
        Some(id) => state.agent.stop(id),
        None => state.agent.stop_all() > 0,
    };
    json_ok(json!({ "stopped": stopped, "session_id": session_id }).to_string())
}

async fn handle_agent_reset(
    State(state): State<Arc<AppState>>,
    Query(params): Query<HashMap<String, String>>,
    body: axum::body::Bytes,
) -> Response {
    if let Err(resp) = require_ready_active(&state) {
        return resp;
    }
    let session_id = parse_optional_session_id(&params, Some(&body));
    match session_id.as_deref() {
        Some(id) => state.agent.close_session(id),
        None => state.agent.reset(),
    }
    json_ok(json!({ "reset": true, "session_id": session_id }).to_string())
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

async fn handle_agent_settings_get(State(state): State<Arc<AppState>>) -> Response {
    let summary_model = state
        .agent
        .store()
        .and_then(|s| {
            s.get_setting(agent::store::SETTING_SUMMARY_MODEL)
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
            agent::store::DEFAULT_OPENROUTER_BASE_URL.to_string(),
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
    let provider_kind = match agent::provider::ProviderKind::from_str(provider_str) {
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
        "typescript" | "ts" | "tsx" | "javascript" | "js" => Some("typescript"),
        "rust" | "rs" => Some("rust"),
        "go" | "golang" => Some("go"),
        _ => None,
    }
}

fn trigger_semantic_for_active(state: &Arc<AppState>) {
    let (repo, token) = match state.active.lock() {
        Ok(active) => {
            if !active.ready {
                return;
            }
            (active.repo.clone(), active.warmup_token)
        }
        Err(_) => return,
    };
    if let Some(repo) = repo {
        spawn_semantic_index(state.clone(), repo, token, None);
    }
}

async fn handle_language_packs_list(
    State(state): State<Arc<AppState>>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    let repo = requested_repo_from_params(&state, &params);
    let Ok(registry) = state.language_packs.lock() else {
        return json_err(anyhow::anyhow!("language pack registry poisoned"));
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
    let res = tokio::task::spawn_blocking(move || -> Result<analysis_cache::LanguagePacksResponse> {
        let mut registry = state_c
            .language_packs
            .lock()
            .map_err(|_| anyhow::anyhow!("language pack registry poisoned"))?;
        registry.configure(&selected)
    })
    .await;
    match res {
        Ok(Ok(response)) => {
            if let Ok(mut cache) = state.latest_worktree_delta.lock() {
                cache.key = None;
                cache.delta = None;
            }
            trigger_semantic_for_active(&state);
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
        return json_error_status(StatusCode::NOT_FOUND, "unknown language pack");
    };
    let state_c = state.clone();
    let res = tokio::task::spawn_blocking(move || -> Result<analysis_cache::LanguagePackInfo> {
        let mut registry = state_c
            .language_packs
            .lock()
            .map_err(|_| anyhow::anyhow!("language pack registry poisoned"))?;
        registry.install(id)
    })
    .await;
    match res {
        Ok(Ok(info)) => {
            if let Ok(mut cache) = state.latest_worktree_delta.lock() {
                cache.key = None;
                cache.delta = None;
            }
            trigger_semantic_for_active(&state);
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
        return json_error_status(StatusCode::NOT_FOUND, "unknown language pack");
    };
    let state_c = state.clone();
    let res = tokio::task::spawn_blocking(move || -> Result<analysis_cache::LanguagePackInfo> {
        let mut registry = state_c
            .language_packs
            .lock()
            .map_err(|_| anyhow::anyhow!("language pack registry poisoned"))?;
        registry.remove(id)
    })
    .await;
    match res {
        Ok(Ok(info)) => {
            if let Ok(mut cache) = state.latest_worktree_delta.lock() {
                cache.key = None;
                cache.delta = None;
            }
            trigger_semantic_for_active(&state);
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
    let semantic = state
        .semantic
        .lock()
        .map(|s| s.clone())
        .unwrap_or_default();
    let packs = state
        .language_packs
        .lock()
        .map(|registry| registry.list(repo.as_deref()))
        .ok();
    let snapshot_keys = repo
        .as_deref()
        .and_then(|repo| {
            state
                .index_cache
                .lock()
                .ok()
                .and_then(|cache| cache.list_scip_snapshot_keys(repo).ok())
        })
        .unwrap_or_default();
    serialize_json(&json!({
        "semantic": semantic,
        "packs": packs.as_ref().map(|p| p.packs.clone()).unwrap_or_default(),
        "needs_setup": packs.as_ref().map(|p| p.needs_setup).unwrap_or(false),
        "data_dir": packs.as_ref().map(|p| p.data_dir.clone()).unwrap_or_default(),
        "snapshot_keys": snapshot_keys,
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
    let snapshot_param = params
        .get("snapshot")
        .cloned()
        .unwrap_or_else(|| "worktree".to_string());

    let res = tokio::task::spawn_blocking(move || -> Result<serde_json::Value> {
        let cache = state
            .index_cache
            .lock()
            .map_err(|_| anyhow::anyhow!("index cache poisoned"))?;
        let index = cache
            .get_cached_index(&repo)
            .ok_or_else(|| anyhow::anyhow!("working snapshot index is not ready"))?;
        let hashes = cache.get_cached_hashes(&repo).unwrap_or_default();
        let mut files: HashMap<String, code_analysis::scip::ScipFileSymbols> = HashMap::new();
        for indexed in &index.files {
            files.insert(
                indexed.path.clone(),
                code_analysis::scip::ScipFileSymbols {
                    symbols: indexed.symbols.clone(),
                    content_hash: hashes.get(&indexed.path).copied(),
                },
            );
        }
        let snapshot_key = if snapshot_param == "base" || snapshot_param == "HEAD" {
            let mut key = format!("ref:{snapshot_param}");
            if cache.load_scip_snapshot(&repo, &key)?.is_none()
                && let Ok(identity) = repo_git::read_head_identity(&repo)
                && let Some(oid) = identity.head_oid
                && cache
                    .load_scip_snapshot(&repo, &format!("commit:{oid}"))?
                    .is_some()
            {
                key = format!("commit:{oid}");
            }
            key
        } else {
            snapshot_param
        };
        let snapshot = cache
            .load_scip_snapshot(&repo, &snapshot_key)?
            .ok_or_else(|| anyhow::anyhow!("semantic snapshot '{snapshot_key}' not available"))?;
        let mapped = code_analysis::scip::MappedScipSnapshot::map(&snapshot, &files);
        let definitions = mapped.definitions_at(&file, line, column);
        let references = mapped.references_at(&file, line, column);
        Ok(json!({
            "file": file,
            "line": line,
            "column": column,
            "snapshot": snapshot_key,
            "definitions": definitions,
            "references": references,
            "stale_files": mapped.stale_files,
        }))
    })
    .await
    .map_err(|e| anyhow::anyhow!("task join error: {e}"))
    .and_then(|r| r);
    match res {
        Ok(value) => serialize_json(&value),
        Err(e) => json_err(e),
    }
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

    fn test_state_with_repo(
        repo: Option<PathBuf>,
        ready: bool,
        phase: &str,
    ) -> Arc<AppState> {
        let index_cache = Arc::new(Mutex::new(analysis_cache::RepoIndexCache::new()));
        let (events_tx, _) = broadcast::channel(16);
        let (progress_tx, _) = broadcast::channel(16);
        let (semantic_progress_tx, _) = broadcast::channel(16);
        let agent = Arc::new(agent::AgentRuntime::with_store(
            index_cache.clone(),
            None,
        ));
        Arc::new(AppState {
            index_cache,
            latest_worktree_delta: Arc::new(Mutex::new(WorktreeDeltaCache::default())),
            events_tx,
            progress_tx,
            language_packs: Arc::new(Mutex::new(
                analysis_cache::LanguagePackRegistry::open(
                    std::env::temp_dir().join(format!(
                        "topo-code-test-packs-{}-{}",
                        std::process::id(),
                        std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_nanos())
                            .unwrap_or(0)
                    )),
                )
                .unwrap_or_else(|_| analysis_cache::LanguagePackRegistry::open(
                    std::env::temp_dir().join("topo-code-test-packs-fallback")
                ).unwrap_or_else(|_| panic!("open test pack registry"))),
            )),
            semantic: Arc::new(Mutex::new(SemanticRepoState::default())),
            semantic_progress_tx,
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
        assert!(body["active_repo"].is_null());
        assert_eq!(body["ready"], false);
        assert_eq!(body["phase"], "idle");

        let resp = handle_delta(State(state.clone()), Query(HashMap::new())).await;
        assert_eq!(resp.status(), StatusCode::CONFLICT);
        let body = response_json(resp).await;
        assert!(body["error"]
            .as_str()
            .is_some_and(|m| m.contains("no repository loaded/active")));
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
        assert_eq!(response_json(resp).await["error_code"], "snapshot_not_ready");

        let mut hood_params = params.clone();
        hood_params.insert("node_id".to_string(), "n1".to_string());
        let resp = handle_neighborhood(State(state.clone()), Query(hood_params)).await;
        assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(response_json(resp).await["error_code"], "snapshot_not_ready");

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
            }),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(response_json(resp).await["error_code"], "snapshot_not_ready");

        for resp in [
            handle_agent_stop(State(state.clone()), Query(HashMap::new()), axum::body::Bytes::new()).await,
            handle_agent_reset(State(state.clone()), Query(HashMap::new()), axum::body::Bytes::new()).await,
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
            assert!(active.git_watcher.is_some(), "expected active git metadata watcher");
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

    #[tokio::test]
    async fn semantic_progress_updates_status_and_emits_events() {
        let repo = init_temp_repo("semantic_progress");
        let repo_str = repo.to_string_lossy().to_string();
        let state = warm_ready_state(&repo);
        {
            let mut semantic = state.semantic.lock().unwrap();
            semantic.repo = Some(repo_str.clone());
            semantic.phase = "indexing".to_string();
            semantic.job_id = 7;
            semantic.progress = Some(SemanticProgressState::default());
        }
        let mut rx = state.semantic_progress_tx.subscribe();
        emit_semantic_progress(
            &state,
            &repo,
            7,
            SemanticProgressState {
                pack_id: Some("typescript".to_string()),
                root: Some("web".to_string()),
                current: 1,
                total: 2,
                elapsed_ms: 42,
                finished: false,
            },
            true,
        );
        let event = rx.try_recv().expect("expected semantic progress event");
        assert_eq!(event.repo, repo_str);
        assert_eq!(event.phase, "indexing");
        assert_eq!(event.pack_id.as_deref(), Some("typescript"));
        assert_eq!(event.root.as_deref(), Some("web"));
        assert_eq!(event.current, 1);
        assert_eq!(event.total, 2);
        assert_eq!(event.elapsed_ms, 42);
        assert!(!event.finished);

        let mut params = HashMap::new();
        params.insert("repo".to_string(), repo_str.clone());
        let body = response_json(
            handle_semantic_status(State(state.clone()), Query(params.clone())).await,
        )
        .await;
        assert_eq!(body["semantic"]["phase"], "indexing");
        assert_eq!(body["semantic"]["progress"]["pack_id"], "typescript");
        assert_eq!(body["semantic"]["progress"]["current"], 1);
        assert_eq!(body["semantic"]["progress"]["total"], 2);
        assert_eq!(body["semantic"]["progress"]["finished"], false);

        emit_semantic_progress(
            &state,
            &repo,
            7,
            SemanticProgressState {
                elapsed_ms: 75,
                finished: true,
                ..Default::default()
            },
            false,
        );
        let finished = rx.try_recv().expect("expected finished semantic event");
        assert!(finished.finished);
        assert_eq!(finished.elapsed_ms, 75);
        let body = response_json(
            handle_semantic_status(State(state.clone()), Query(params)).await,
        )
        .await;
        assert!(body["semantic"]["progress"].is_null());

        // Stale job events are ignored.
        emit_semantic_progress(
            &state,
            &repo,
            6,
            SemanticProgressState {
                pack_id: Some("rust".to_string()),
                current: 1,
                total: 1,
                finished: false,
                ..Default::default()
            },
            true,
        );
        assert!(rx.try_recv().is_err());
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
        std::fs::write(
            repo.join("src/lib.rs"),
            "pub fn hello_v2() {}\n",
        )
        .unwrap();
        {
            let mut cache = state.index_cache.lock().unwrap();
            cache.sync_paths(&repo, &["src/lib.rs".to_string()]).unwrap();
        }
        let mut range_params = params.clone();
        range_params.insert("base".to_string(), "HEAD~1".to_string());
        let resp = handle_delta(State(state.clone()), Query(range_params)).await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        let body = response_json(resp).await;
        assert!(body["error"].as_str().is_some_and(|m| m.contains("base")));

        let resp = handle_delta(State(state.clone()), Query(params.clone())).await;
        assert_eq!(resp.status(), StatusCode::OK);
        let first = response_json(resp).await;
        assert!(first["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|n| n["name"] == "hello_v2"));

        let mut events = state.events_tx.subscribe();
        // Commit the already-indexed working content: HEAD moves without a working-tree change.
        assert!(Command::new("git").current_dir(&repo).args(["add", "-A"]).status().unwrap().success());
        assert!(Command::new("git").current_dir(&repo).args(["commit", "-m", "v2"]).status().unwrap().success());

        // No watcher is installed in this unit-test state; request-boundary fingerprint check
        // acts as the missed-event safety net, invalidates the delta cache, and emits refresh.
        let resp = handle_delta(State(state.clone()), Query(params.clone())).await;
        assert_eq!(resp.status(), StatusCode::OK);
        let second = response_json(resp).await;
        assert!(second["nodes"].as_array().unwrap().is_empty(), "{second}");
        assert!(events.try_recv().is_ok(), "expected delta_updated refresh event");

        // Branch switch to another ref at the same commit is also detected/refreshed.
        let old_symbolic = state.active.lock().unwrap().head_symbolic_ref.clone();
        assert!(Command::new("git").current_dir(&repo).args(["checkout", "-b", "feature"]).status().unwrap().success());
        let resp = handle_delta(State(state.clone()), Query(params)).await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert!(events.try_recv().is_ok(), "expected refresh event on branch switch");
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
        assert!(is_ref_metadata_path(&git_dir.join("HEAD"), git_dir, common_dir, reftable));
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
        assert!(!is_ref_metadata_path(&git_dir.join("index"), git_dir, common_dir, reftable));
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
        assert!(Command::new("git")
            .current_dir(&repo)
            .args(["config", "user.email", "test@topo-code.dev"])
            .status()
            .unwrap()
            .success());
        assert!(Command::new("git")
            .current_dir(&repo)
            .args(["config", "user.name", "Topo Code Test"])
            .status()
            .unwrap()
            .success());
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
        assert!(Command::new("git")
            .current_dir(&repo)
            .args(["checkout", "-b", "feature"])
            .status()
            .unwrap()
            .success());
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
        assert!(Command::new("git")
            .current_dir(&repo)
            .args(["commit", "--allow-empty", "-m", "reftable-commit"])
            .status()
            .unwrap()
            .success());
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
        assert!(Command::new("git")
            .current_dir(&main)
            .args(["worktree", "add", wt.to_string_lossy().as_ref(), "-b", "wtbranch"])
            .status()
            .unwrap()
            .success());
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
            assert_eq!(active.head_symbolic_ref.as_deref(), Some("refs/heads/wtbranch"));
        }
        let old_oid = state.active.lock().unwrap().head_oid.clone();
        let mut events = state.events_tx.subscribe();
        assert!(Command::new("git")
            .current_dir(&wt)
            .args(["commit", "--allow-empty", "-m", "empty"])
            .status()
            .unwrap()
            .success());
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
            .args(["worktree", "remove", "--force", wt.to_string_lossy().as_ref()])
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
        std::fs::write(
            repo.join("src/lib.rs"),
            "pub fn hello_v2() {}\n",
        )
        .unwrap();
        std::fs::write(
            repo.join("src/second.rs"),
            "pub fn second_fn() {}\n",
        )
        .unwrap();

        let deadline = Instant::now() + Duration::from_secs(4);
        let mut saw_event = false;
        while Instant::now() < deadline {
            if let Ok(Ok(_)) = tokio::time::timeout(Duration::from_millis(150), events.recv()).await
            {
                saw_event = true;
                break;
            }
        }
        assert!(saw_event, "expected delta_updated refresh from working-tree watcher");
        {
            let cache = state.index_cache.lock().unwrap();
            let manifest = cache.working_manifest(&repo).unwrap();
            assert!(manifest.entries.contains_key("src/second.rs"));
            assert!(manifest.generation > gen_before);
            let index = cache.get_cached_index(&repo).unwrap();
            assert!(index
                .files
                .iter()
                .any(|f| f.path == "src/second.rs" && f.symbols.iter().any(|s| s.name == "second_fn")));
            assert!(index
                .files
                .iter()
                .any(|f| f.path == "src/lib.rs" && f.symbols.iter().any(|s| s.name == "hello_v2")));
        }

        let mut params = HashMap::new();
        params.insert("repo".to_string(), repo.to_string_lossy().to_string());
        let resp = handle_delta(State(state.clone()), Query(params)).await;
        assert_eq!(resp.status(), StatusCode::OK);
        let delta = response_json(resp).await;
        assert!(delta["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|n| n["name"] == "second_fn"));
        let nodes = delta["nodes"].as_array().unwrap();
        assert!(nodes.iter().any(|n| n["name"] == "hello_v2"));
        let hello = nodes
            .iter()
            .find(|n| n["name"] == "hello_v2")
            .expect("hello_v2 node");
        assert!(hello["text_diff"]
            .as_str()
            .is_some_and(|d| d.contains("hello_v2")));

        // Drill-down endpoint materializes the specific node projection.
        let handle = hello["handle"].as_str().unwrap().to_string();
        let mut detail_params = HashMap::new();
        detail_params.insert("repo".to_string(), repo.to_string_lossy().to_string());
        detail_params.insert("node_id".to_string(), handle.clone());
        let detail = handle_node_detail(State(state.clone()), Query(detail_params.clone())).await;
        assert_eq!(detail.status(), StatusCode::OK);
        let detail_body = response_json(detail).await;
        assert!(detail_body["text_diff"]
            .as_str()
            .is_some_and(|d| d.contains("hello_v2")));

        let hood = handle_neighborhood(State(state.clone()), Query(detail_params)).await;
        assert_eq!(hood.status(), StatusCode::OK);
        let hood_body = response_json(hood).await;
        assert!(hood_body["target"]["text_diff"]
            .as_str()
            .is_some_and(|d| d.contains("hello_v2")));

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
                    && index
                        .files
                        .iter()
                        .any(|f| f.path == "src/nested/deep/mod.rs" && f.symbols.iter().any(|s| s.name == "nested_fn"))
                {
                    saw_event = true;
                    break;
                }
            }
        }
        assert!(saw_event, "expected newly created subdirectory file to be watched and indexed");
        let _ = std::fs::remove_dir_all(&repo);
    }
}
