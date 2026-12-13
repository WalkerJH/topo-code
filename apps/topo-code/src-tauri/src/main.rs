use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use topos_core::NeighborhoodResponse;
use topos_protocol::SystemDelta;

#[derive(Default)]
struct DeltaCache {
    key: Option<(PathBuf, String)>,
    delta: Option<SystemDelta>,
    enriched: bool,
}

struct TauriAppState {
    index_cache: Arc<Mutex<topos_core::RepoIndexCache>>,
    delta_cache: Arc<Mutex<DeltaCache>>,
    warming_repos: Arc<Mutex<HashSet<PathBuf>>>,
}

impl TauriAppState {
    fn new() -> Self {
        Self {
            index_cache: Arc::new(Mutex::new(topos_core::RepoIndexCache::open_default())),
            delta_cache: Arc::new(Mutex::new(DeltaCache::default())),
            warming_repos: Arc::new(Mutex::new(HashSet::new())),
        }
    }
}

#[tauri::command]
fn list_branches(repo: String) -> Result<Vec<String>, String> {
    topos_core::list_branches(&PathBuf::from(repo)).map_err(|e| e.to_string())
}

#[tauri::command]
fn compute_delta(
    state: tauri::State<'_, TauriAppState>,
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
        spawn_index_warmup(
            state.index_cache.clone(),
            state.delta_cache.clone(),
            state.warming_repos.clone(),
            repo_path.clone(),
            base.clone(),
        );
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
    state: tauri::State<'_, TauriAppState>,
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
    state: tauri::State<'_, TauriAppState>,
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
    state: tauri::State<'_, TauriAppState>,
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
    state: tauri::State<'_, TauriAppState>,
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

fn spawn_index_warmup(
    index_cache: Arc<Mutex<topos_core::RepoIndexCache>>,
    delta_cache: Arc<Mutex<DeltaCache>>,
    warming_repos: Arc<Mutex<HashSet<PathBuf>>>,
    repo_path: PathBuf,
    base: String,
) {
    let key = std::fs::canonicalize(&repo_path).unwrap_or_else(|_| repo_path.clone());
    if let Ok(mut warming) = warming_repos.lock() {
        if !warming.insert(key.clone()) {
            return;
        }
    }

    std::thread::spawn(move || {
        const WARMUP_BATCH_SIZE: usize = 16;
        const WARMUP_PACING: Duration = Duration::from_millis(25);

        loop {
            let step = {
                let Ok(mut idx_cache) = index_cache.lock() else {
                    break;
                };
                idx_cache.refresh_batch(&repo_path, WARMUP_BATCH_SIZE)
            };

            match step {
                Ok(status) if status.has_more => std::thread::sleep(WARMUP_PACING),
                Ok(_) => {
                    let target_key = (repo_path.clone(), base.clone());
                    let cached_unriched = delta_cache.lock().ok().and_then(|dcache| {
                        if dcache.key.as_ref() == Some(&target_key) && !dcache.enriched {
                            dcache.delta.clone()
                        } else {
                            None
                        }
                    });

                    let enriched_delta = if let Ok(mut idx_cache) = index_cache.lock()
                        && let Ok(index) = idx_cache.get_or_refresh(&repo_path)
                    {
                        if let Some(mut delta) = cached_unriched {
                            index.enrich_cached_delta(&mut delta);
                            Some(delta)
                        } else {
                            topos_core::compute_delta_with_index(&repo_path, &base, None, index)
                                .ok()
                        }
                    } else {
                        None
                    };

                    if let Some(enriched) = enriched_delta
                        && let Ok(mut dcache) = delta_cache.lock()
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

        if let Ok(mut warming) = warming_repos.lock() {
            warming.remove(&key);
        }
    });
}

fn main() {
    topos_core::init_thread_pool(None);
    tauri::Builder::default()
        .manage(TauriAppState::new())
        .invoke_handler(tauri::generate_handler![
            list_branches,
            compute_delta,
            is_delta_enriched,
            get_neighborhood,
            read_file_lines,
            list_mapped_repos,
            delete_mapped_repo
        ])
        .run(tauri::generate_context!())
        .expect("error while running Topo Code");
}
