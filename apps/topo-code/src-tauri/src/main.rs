use notify_debouncer_mini::notify::event::ModifyKind;
use notify_debouncer_mini::notify::{
    Event as NotifyEvent, EventKind, RecommendedWatcher, RecursiveMode, Watcher,
    recommended_watcher,
};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::{Emitter, Manager};
use topos_core::NeighborhoodResponse;
use topos_protocol::SystemDelta;

#[derive(Default)]
struct DeltaCache {
    key: Option<(PathBuf, String)>,
    delta: Option<SystemDelta>, 
    enriched: bool,
    last_sink_at: Option<Instant>,
}

struct TauriAppState {
    index_cache: Arc<Mutex<topos_core::RepoIndexCache>>,
    delta_cache: Arc<Mutex<DeltaCache>>,
    warming_repos: Arc<Mutex<HashSet<PathBuf>>>,
    agent: Arc<topos_agent::AgentRuntime>,
    tokio_rt: tokio::runtime::Runtime,
}

impl TauriAppState {
    fn new() -> Self {
        let index_cache = Arc::new(Mutex::new(topos_core::RepoIndexCache::open_default()));
        let delta_cache = Arc::new(Mutex::new(DeltaCache::default()));
        let warming_repos = Arc::new(Mutex::new(HashSet::new()));

        // DeltaSink that pushes events via Tauri after cache update.
        let delta_cache_for_sink = delta_cache.clone();
        let delta_sink: topos_agent::session::DeltaSink = Arc::new(move |repo, delta| {
            if let Ok(mut dcache) = delta_cache_for_sink.lock() {
                dcache.key = Some((repo.to_path_buf(), "HEAD".to_string()));
                dcache.delta = Some(delta);
                dcache.enriched = true;
                dcache.last_sink_at = Some(Instant::now());
            }
        });

        let agent = Arc::new(topos_agent::AgentRuntime::new(
            index_cache.clone(),
            Some(delta_sink),
        ));

        let tokio_rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("tokio runtime");

        Self {
            index_cache,
            delta_cache,
            warming_repos,
            agent,
            tokio_rt,
        }
    }
}

fn main() {
    topos_core::init_thread_pool(None);
    tauri::Builder::default()
        .manage(Arc::new(TauriAppState::new()))
        .setup(|app| {
            let state = app.state::<Arc<TauriAppState>>();
            let handle = app.handle().cloned();

            // Bridge agent events to Tauri's frontend event system.
            state.tokio_rt.spawn({
                let agent = state.agent.clone();
                let handle = handle.clone();
                async move {
                    let mut rx = agent.subscribe();
                    loop {
                        match rx.recv().await {
                            Ok(ev) => {
                                let _ = handle.emit("agent_event", &ev);
                            }
                            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                            Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                        }
                    }
                }
            });

            // Start file watcher for live delta updates.
            state.tokio_rt.spawn({
                let state = state.clone();
                let repo_path = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
                async move {
                    let _watcher = spawn_repo_watcher(state, handle, &repo_path);
                    // Keep the watcher alive for the process lifetime.
                    let () = std::future::pending().await;
                }
            });

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            list_branches,
            compute_delta,
            is_delta_enriched,
            get_neighborhood,
            read_file_lines,
            list_mapped_repos,
            delete_mapped_repo,
            agent_state,
            agent_prompt,
            agent_stop,
            agent_revert,
            agent_reset,
            agent_sessions_list,
            agent_session_load,
            agent_settings_get,
            agent_settings_put,
            agent_profiles_list,
            agent_profiles_upsert,
            agent_profiles_activate,
            agent_profiles_delete,
            agent_models,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Topo Code");
}

// ── Inspector commands (existing, preserved) ──

#[tauri::command]
fn list_branches(repo: String) -> Result<Vec<String>, String> {
    topos_core::list_branches(&PathBuf::from(repo)).map_err(|e| e.to_string())
}

#[tauri::command]
fn compute_delta(
    state: tauri::State<'_, Arc<TauriAppState>>,
    repo: String,
    base: String,
) -> Result<SystemDelta, String> {
    let repo_path = PathBuf::from(&repo);
    let cache_key = (repo_path.clone(), base.clone());

    if let Ok(dcache) = state.delta_cache.lock()
        && dcache.key.as_ref() == Some(&cache_key)
        && let Some(cached) = &dcache.delta
    {
        return Ok(cached.clone());
    }

    let is_warm = state
        .index_cache
        .lock()
        .map_err(|_| "index cache poisoned".to_string())?
        .hydrate_from_disk(&repo_path);

    let (delta, enriched) = if is_warm {
        let mut idx_cache = state
            .index_cache
            .lock()
            .map_err(|_| "index cache poisoned".to_string())?;
        let index = idx_cache
            .get_or_refresh(&repo_path)
            .map_err(|e| e.to_string())?;
        let d = topos_core::compute_delta_with_index(&repo_path, &base, None, index)
            .map_err(|e| e.to_string())?;
        (d, true)
    } else {
        let d = topos_core::compute_delta_unriched(&repo_path, &base, None)
            .map_err(|e| e.to_string())?;
        spawn_index_warmup(state.clone(), repo_path.clone(), base.clone());
        (d, false)
    };

    if let Ok(mut dcache) = state.delta_cache.lock() {
        dcache.key = Some(cache_key);
        dcache.delta = Some(delta.clone());
        dcache.enriched = enriched;
    }

    Ok(delta)
}

#[tauri::command]
fn is_delta_enriched(
    state: tauri::State<'_, Arc<TauriAppState>>,
    repo: String,
    base: String,
) -> bool {
    let cache_key = (PathBuf::from(repo), base);
    state
        .delta_cache
        .lock()
        .map(|dcache| dcache.key.as_ref() == Some(&cache_key) && dcache.enriched)
        .unwrap_or(false)
}

#[tauri::command]
fn get_neighborhood(
    state: tauri::State<'_, Arc<TauriAppState>>,
    repo: String,
    base: String,
    node_id: String,
) -> Result<NeighborhoodResponse, String> {
    let repo_path = PathBuf::from(&repo);
    let cache_key = (repo_path.clone(), base.clone());

    let cached_delta = state
        .delta_cache
        .lock()
        .ok()
        .and_then(|dcache| {
            if dcache.key.as_ref() == Some(&cache_key) {
                dcache.delta.clone()
            } else {
                None
            }
        });

    let delta = match cached_delta {
        Some(d) => d,
        None => compute_delta(state, repo, base)?,
    };

    topos_core::get_neighborhood(&delta, &repo_path, &node_id, "both").map_err(|e| e.to_string())
}

#[tauri::command]
fn read_file_lines(
    repo: String,
    file: String,
    start: usize,
    end: usize,
    git_ref: Option<String>,
) -> Result<Vec<String>, String> {
    topos_core::read_file_lines(&PathBuf::from(repo), &file, start, end, git_ref.as_deref())
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn list_mapped_repos(
    state: tauri::State<'_, Arc<TauriAppState>>,
) -> Result<Vec<topos_core::CachedRepoInfo>, String> {
    state
        .index_cache
        .lock()
        .map_err(|_| "index cache poisoned".to_string())?
        .list_disk_repos()
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn delete_mapped_repo(
    state: tauri::State<'_, Arc<TauriAppState>>,
    repo_key: String,
) -> Result<(), String> {
    let trimmed = repo_key.trim();
    if trimmed.is_empty() {
        return Err("repo_key must not be empty".to_string());
    }
    state
        .index_cache
        .lock()
        .map_err(|_| "index cache poisoned".to_string())?
        .delete_repo_by_key(trimmed)
        .map_err(|e| e.to_string())?;

    if let Ok(mut dcache) = state.delta_cache.lock()
        && let Some((cached_repo, _)) = &dcache.key
    {
        let canonical =
            std::fs::canonicalize(cached_repo).unwrap_or_else(|_| cached_repo.clone());
        if canonical.to_string_lossy().as_ref() == trimmed
            || cached_repo.to_string_lossy().as_ref() == trimmed
        {
            dcache.key = None;
            dcache.delta = None;
            dcache.enriched = false;
        }
    }
    Ok(())
}

// ── Agent commands ──

#[tauri::command]
fn agent_state(
    state: tauri::State<'_, Arc<TauriAppState>>,
) -> Result<Option<topos_agent::SessionSnapshot>, String> {
    Ok(state.agent.snapshot())
}

#[derive(Debug, serde::Deserialize)]
struct AgentPromptRequest {
    #[serde(default)]
    repo: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    profile_id: Option<String>,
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

#[tauri::command]
fn agent_prompt(
    state: tauri::State<'_, Arc<TauriAppState>>,
    req: AgentPromptRequest,
) -> Result<topos_agent::SessionSnapshot, String> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let repo = req
        .repo
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or(cwd);
    let model = req
        .model
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or("anthropic/claude-sonnet-4.5")
        .to_string();

    let config = topos_agent::AgentConfig {
        repo,
        model,
        profile_id: req.profile_id,
        api_key: req.api_key,
        base_url: req.base_url,
        inject_repo_outline: req.inject_repo_outline.unwrap_or(true),
        max_outline_lines: req.max_outline_lines.unwrap_or(120),
        max_turns: req.max_turns,
        client_send_at_ms: req.client_send_at_ms,
    };

    state.agent.start_prompt(config, req.prompt).map_err(|e| e.to_string())
}

#[tauri::command]
fn agent_stop(
    state: tauri::State<'_, Arc<TauriAppState>>,
) -> bool {
    state.agent.stop()
}

#[tauri::command]
fn agent_revert(
    state: tauri::State<'_, Arc<TauriAppState>>,
) -> Result<String, String> {
    state.agent.revert().map_err(|e| e.to_string())
}

#[tauri::command]
fn agent_reset(
    state: tauri::State<'_, Arc<TauriAppState>>,
) {
    state.agent.reset();
}

#[derive(Debug, serde::Deserialize)]
struct SessionsQuery {
    #[serde(default)]
    repo: Option<String>,
}

#[tauri::command]
fn agent_sessions_list(
    state: tauri::State<'_, Arc<TauriAppState>>,
    q: SessionsQuery,
) -> Result<Vec<topos_agent::SessionListItem>, String> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let repo = q
        .repo
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or(cwd);
    state.agent.list_sessions(&repo).map_err(|e| e.to_string())
}

#[tauri::command]
fn agent_session_load(
    state: tauri::State<'_, Arc<TauriAppState>>,
    id: String,
) -> Result<topos_agent::SessionSnapshot, String> {
    state.agent.load_session(&id).map_err(|e| e.to_string())
}

#[tauri::command]
fn agent_settings_get(
    state: tauri::State<'_, Arc<TauriAppState>>,
) -> Result<serde_json::Value, String> {
    let summary_model = state
        .agent
        .auth_store()
        .and_then(|s| s.get_setting(topos_agent::store::SETTING_SUMMARY_MODEL).ok())
        .flatten();
    Ok(serde_json::json!({ "summary_model": summary_model }))
}

#[derive(Debug, serde::Deserialize)]
struct UpdateAgentSettingsRequest {
    #[serde(default)]
    summary_model: Option<String>,
}

#[tauri::command]
fn agent_settings_put(
    state: tauri::State<'_, Arc<TauriAppState>>,
    req: UpdateAgentSettingsRequest,
) -> Result<serde_json::Value, String> {
    let Some(store) = state.agent.auth_store() else {
        return Err("agent store is not available".to_string());
    };
    store
        .set_setting(
            topos_agent::store::SETTING_SUMMARY_MODEL,
            req.summary_model.as_deref(),
        )
        .map_err(|e| e.to_string())?;
    let summary_model = store
        .get_setting(topos_agent::store::SETTING_SUMMARY_MODEL)
        .ok()
        .flatten();
    Ok(serde_json::json!({ "summary_model": summary_model }))
}

#[tauri::command]
fn agent_profiles_list(
    state: tauri::State<'_, Arc<TauriAppState>>,
) -> Result<serde_json::Value, String> {
    let Some(store) = state.agent.auth_store() else {
        return Ok(serde_json::json!({
            "profiles": Vec::<topos_agent::ProviderProfileView>::new(),
            "env_fallback_available": topos_agent::store::env_openrouter_key_available(),
        }));
    };
    let profiles = store.list_profiles().map_err(|e| e.to_string())?;
    Ok(serde_json::json!({
        "profiles": profiles,
        "env_fallback_available": topos_agent::store::env_openrouter_key_available(),
    }))
}

#[tauri::command]
fn agent_profiles_upsert(
    state: tauri::State<'_, Arc<TauriAppState>>,
    input: topos_agent::UpsertProfileInput,
) -> Result<serde_json::Value, String> {
    let Some(store) = state.agent.auth_store() else {
        return Err("persistent auth store unavailable".to_string());
    };
    let profile = store.upsert_profile(input).map_err(|e| e.to_string())?;
    Ok(serde_json::json!({ "profile": profile }))
}

#[tauri::command]
fn agent_profiles_activate(
    state: tauri::State<'_, Arc<TauriAppState>>,
    id: String,
) -> Result<serde_json::Value, String> {
    let Some(store) = state.agent.auth_store() else {
        return Err("persistent auth store unavailable".to_string());
    };
    let profile = store.activate_profile(&id).map_err(|e| e.to_string())?;
    Ok(serde_json::json!({ "profile": profile }))
}

#[tauri::command]
fn agent_profiles_delete(
    state: tauri::State<'_, Arc<TauriAppState>>,
    id: String,
) -> Result<serde_json::Value, String> {
    let Some(store) = state.agent.auth_store() else {
        return Err("persistent auth store unavailable".to_string());
    };
    let deleted = store.delete_profile(&id).map_err(|e| e.to_string())?;
    Ok(serde_json::json!({ "deleted": deleted }))
}

#[derive(Debug, serde::Deserialize)]
struct AgentModelsQuery {
    #[serde(default)]
    provider: Option<String>,
    #[serde(default)]
    profile_id: Option<String>,
    #[serde(default)]
    refresh: Option<bool>,
}

/// We fetch models synchronously using the tokio runtime so the command can block.
#[tauri::command]
fn agent_models(
    state: tauri::State<'_, Arc<TauriAppState>>,
    query: AgentModelsQuery,
) -> Result<serde_json::Value, String> {
    let (resolved_provider, base_url, api_key) = match state.agent.auth_store() {
        Some(store) => {
            let resolved = store
                .resolve_catalog_auth(query.profile_id.as_deref())
                .map_err(|e| e.to_string())?;
            (resolved.provider, resolved.base_url, Some(resolved.api_key))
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
    let provider_kind =
        topos_agent::provider::ProviderKind::from_str(provider_str).map_err(|e| e.to_string())?;

    let models = state.tokio_rt.block_on(topos_agent::provider::fetch_models(
        provider_kind,
        state.agent.http_client(),
        &base_url,
        api_key.as_deref(),
    ))
    .map_err(|e| e.to_string())?;

    Ok(serde_json::json!({
        "provider": provider_kind.as_str(),
        "models": models,
        "cached": false,
    }))
}

// ── Index warmup ──

fn spawn_index_warmup(
    state: Arc<TauriAppState>,
    repo_path: PathBuf,
    base: String,
) {
    let key = std::fs::canonicalize(&repo_path).unwrap_or_else(|_| repo_path.clone());
    if let Ok(mut warming) = state.warming_repos.lock() {
        if !warming.insert(key.clone()) {
            return;
        }
    }

    let state_c = state.clone();
    state.tokio_rt.spawn(async move {
        const WARMUP_BATCH_SIZE: usize = 16;
        const WARMUP_PACING: Duration = Duration::from_millis(25);

        loop {
            let step = {
                let Ok(mut idx_cache) = state_c.index_cache.lock() else {
                    break;
                };
                idx_cache.refresh_batch(&repo_path, WARMUP_BATCH_SIZE)
            };

            match step {
                Ok(status) if status.has_more => tokio::time::sleep(WARMUP_PACING).await,
                Ok(_) => {
                    let target_key = (repo_path.clone(), base.clone());
                    let cached_unriched = state_c.delta_cache.lock().ok().and_then(|dcache| {
                        if dcache.key.as_ref() == Some(&target_key) && !dcache.enriched {
                            dcache.delta.clone()
                        } else {
                            None
                        }
                    });

                    let enriched_delta = if let Ok(mut idx_cache) = state_c.index_cache.lock()
                        && let Ok(index) = idx_cache.get_or_refresh(&repo_path)
                    {
                        if let Some(mut delta) = cached_unriched {
                            index.enrich_cached_delta(&mut delta);
                            Some(delta)
                        } else {
                            topos_core::compute_delta_with_index(&repo_path, &base, None, index).ok()
                        }
                    } else {
                        None
                    };

                    if let Some(enriched) = enriched_delta
                        && let Ok(mut dcache) = state_c.delta_cache.lock()
                    {
                        dcache.key = Some(target_key);
                        dcache.delta = Some(enriched);
                        dcache.enriched = true;
                    }
                    break;
                }
                Err(_) => break,
            }
        }

        if let Ok(mut warming) = state_c.warming_repos.lock() {
            warming.remove(&key);
        }
    });
}

// ── File watcher (ported from crates/topos-cli/src/server.rs) ──

fn is_mutating_event(ev: &NotifyEvent) -> bool {
    let mutating_kind = matches!(
        ev.kind,
        EventKind::Create(_)
            | EventKind::Remove(_)
            | EventKind::Modify(ModifyKind::Data(_) | ModifyKind::Name(_) | ModifyKind::Any)
    );
    mutating_kind && ev.paths.iter().any(|p| !should_ignore_path(p))
}

fn spawn_repo_watcher(
    state: Arc<TauriAppState>,
    handle: tauri::AppHandle,
    repo: &Path,
) -> Option<RecommendedWatcher> {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<()>();
    let mut watcher = recommended_watcher(move |res: notify_debouncer_mini::notify::Result<NotifyEvent>| {
        let Ok(ev) = res else { return };
        if is_mutating_event(&ev) {
            let _ = tx.send(());
        }
    })
    .ok()?;

    if watch_non_ignored_dirs(&mut watcher, repo).is_err() {
        return None;
    }

    let repo_label = repo.to_string_lossy().to_string();
    let delta_cache = state.delta_cache.clone();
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

            let suppressed = if let Ok(mut cache) = delta_cache.lock() {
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
                let _ = handle.emit("delta_updated", serde_json::json!({ "repo": repo_label }));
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