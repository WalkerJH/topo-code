pub mod ast_diff;
pub mod boundary;
pub mod engine;
pub mod explore;
pub mod git;
pub mod index;
pub mod index_store;
pub mod lang;
pub mod matcher;
pub mod parsed;
pub mod projection;
pub mod query;
pub mod workspace;

pub use boundary::{
    ContentHash, FileClassifier, PathClassification, WorkingManifest, canonical_git_repo,
    is_structural_path,
};
pub use engine::{
    compute_delta, compute_delta_from_files, compute_delta_unified_with_cache,
    compute_delta_with_index,
};
pub use parsed::{ParsedOutcome, ParsedStateCache};
pub use projection::{NodeProjection, materialize_node_projection};
pub use git::{ChangedFile, FileStatus, read_file_lines, resolve_delta_key};
pub use boundary::MAX_INDEX_FILE_BYTES;
pub use index::{IndexBatchStatus, IndexRefreshStats, RepoIndex, RepoIndexCache};
pub use index_store::{CachedRepoInfo, default_index_cache_path};
pub use query::{NeighborEntry, NeighborhoodResponse, find_node, get_neighborhood};
pub use topos_protocol as protocol;

/// Caps `rayon`'s global thread pool so indexing does not saturate all CPU cores.
/// Respects `RAYON_NUM_THREADS` if explicitly set by the caller.
pub fn init_thread_pool(max_threads: Option<usize>) {
    if std::env::var_os("RAYON_NUM_THREADS").is_some() {
        return;
    }
    let default_cap = std::thread::available_parallelism()
        .map(|n| (n.get() / 4).clamp(1, 2))
        .unwrap_or(1);
    let threads = max_threads.unwrap_or(default_cap).max(1);
    let _ = rayon::ThreadPoolBuilder::new()
        .num_threads(threads)
        .build_global();
}
