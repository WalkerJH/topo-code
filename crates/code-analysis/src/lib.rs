pub mod boundary;
pub mod explore;
pub mod index;
pub mod lang;
pub mod parsed;
pub mod scip;
pub mod search;
pub mod snapshot;
pub mod workspace;

pub use boundary::{
    ContentHash, FileClassifier, MAX_INDEX_FILE_BYTES, PathClassification, WorkingManifest,
    is_structural_path,
};
pub use explore::read_span_snippet;
pub use index::{IndexedFile, RepoIndex};
pub use parsed::{ParsedOutcome, ParsedStateCache};
pub use snapshot::{FileStamp, IndexBatchStatus, IndexRefreshStats, PersistFn, SnapshotState};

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
