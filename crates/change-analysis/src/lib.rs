pub mod ast_diff;
pub mod changed_files;
pub mod engine;
pub mod enrich;
pub mod incremental;
pub mod matcher;
pub mod projection;
pub mod query;
pub mod semantic;

pub use changed_files::{filter_changed_files, read_changed_files};
pub use engine::{
    compute_delta, compute_delta_from_files, compute_delta_from_files_with_roots,
    compute_delta_unified_with_cache, compute_delta_unified_with_cache_with_keys,
    compute_delta_with_index, finalize_delta_facts,
};
pub use enrich::{
    enrich_cached_delta, enrich_delta, enrich_delta_excluding, unchanged_candidate_files,
};
pub use incremental::{IncrementalDelta, IncrementalDeltaStats};
pub use projection::{
    NodeProjection, ProjectionCache, ProjectionKey, ProjectionKeys,
    materialize_delta_projections_with_cache, materialize_node_in_place,
    materialize_node_projection,
};
pub use query::{NeighborEntry, NeighborhoodResponse, find_node, get_neighborhood};
pub use semantic::{
    SemanticEnricher, SemanticResolution, apply_semantic_enricher,
    apply_semantic_resolution, apply_semantic_resolution_to_edges,
};
