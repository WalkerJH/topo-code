# Enriched `grep` and Retiring `find_references`

## Summary

Agents reliably use `grep` and reliably ignore `find_references`, even though the tool
descriptions and the noisy-result tip cross-reference it. Adding another opt-in flag to
`grep` would fail the same way. Instead, enrich the `grep` return value: agents already
asked for it, so the information arrives passively.

The enrichment is driven by where the hits are, not by guessing what the pattern means.
`find_references` went symbol -> lines; an enriched `grep` already has lines and uses the
index to map each hit position back to symbols. This keeps symbol semantics for
identifier-like hits while leaving comment/text searches as honest text results.

The implementation must be strictly opportunistic: when the index is cold, incomplete, or
the hit files are outside the index, `grep` returns exactly what it returns today.

## Goals

- Per-hit annotation for repo-relative indexed files:
  - `def` - the hit line is where an indexed symbol starts.
  - `ref` - a `call` or `type_ref` starts on the hit line and resolves through the existing
    import/package/language/owner rules.
  - `text` - indexed file, but no def/call/type-ref at that line.
  - `unindexed` - file is not in the index (docs, config, ignored, oversized, outside repo).
- Grouping for concision: definitions with their signature; references collapsed by
  enclosing symbol with site counts; text/unindexed hits kept as raw lines.
- Correct freshness: annotations must reflect the bytes `grep` just read, including after
  an agent edit.
- No new `grep` parameters.
- Retire `find_references` from the advertised toolset once validated.

## Non-goals (v1)

- Repo-wide reference/neighborhood/callee scans, or a direction option.
- Comment-vs-string-vs-prose classification. The index does not retain comments, string
  literals, doc-comment attachment, or markdown headings, so we must not claim to know
  them.
- Doc/heading landmarks for non-code files.
- Exact totals beyond `limit` (current grep early-exits at the limit; keep that cost
  profile).

## Grounding: what Topo Code can actually derive

From `RepoIndex` / `IndexedFile`:

- Symbols: kind, name, qualified name, owner name, visibility, span (lines + bytes),
  signature first line, body span.
- Imports.
- Calls: `callee`, `qualifier`, `byte_offset`, `enclosing_symbol`.
- Type refs: `type_name`, `byte_offset`, `enclosing_symbol`.

Existing helpers to reuse:

- `call_matches_symbol` / `type_ref_matches_symbol` (`lang/mod.rs`) for import/package/
  owner/language-scoped resolution.
- `find_enclosing_symbol` span-containment search (`lang/mod.rs`, currently `pub(crate)`).
- Compact row vocabulary from `find_symbol` / `symbol_neighborhood` (`explore.rs`):
  `kind_label`, `vis_label`, first signature line, `file:start-end`, canonical id.
- `FileClassifier` for ignore/visibility/supported-language checks.
- `ContentHash` (BLAKE3) and `RepoIndexCache::sync_paths` for targeted freshness.

We cannot distinguish comments from string literals, so unresolved hits are labeled
`text`, never "comment".

## Output contract

```
grep "compute_delta" — 9 matches in 5 files (1 def, 6 refs → 3 symbols, 2 text, 1 unindexed)

def
  fn compute_delta  crates/topo-core/src/engine.rs:142-178  [pub]  id=sym:...
    fn compute_delta(manifest: &Manifest, prev: &Manifest) -> Delta

refs (6 sites → 3 symbols)
  fn Engine::reconcile   crates/app/src/engine.rs:201
  fn handlers::apply     crates/server/src/lib.rs:412, 430, 455, 480

text (2, indexed files — no resolved code ref)
  crates/app/src/engine.rs:60: // compute_delta assumes sorted input
  ...

unindexed (1)
  docs/design.md:88: compute_delta is a no-op when ...
```

Rules:

- Sections with no hits are omitted.
- Reference rows are keyed by enclosing symbol and list all matched site line numbers
  (e.g. `path:412, 430, 455, 480`), matching the existing import-scoped caller semantics
  without a separate neighborhood scan and without hiding actionable line numbers behind
  a bare `(+N sites)` count.
- Text/unindexed rows keep today's `path:line: preview` shape and repo-relative paths
  (directly feedable to `read`; do not compress with `compact_file_label`).
- Truncation footer remains:
  `[truncated: showing first {limit} matches (limit reached); narrow with path= or include= or raise limit]`
- Zero hits and cold/fallback paths keep today's output, including `No matches found.`
- Early exit on `limit` stays; header counts describe the returned hits (`showing N`),
  not an exact repository-wide total.

## Implementation milestones

### 1. Core annotator and renderer (`code-analysis`)

Add `crates/code-analysis/src/search.rs` (exported from `lib.rs`).

- Input type, e.g. `SearchHit { path, line (1-based), line_byte_start, line_byte_end, line_text }`.
  Byte ranges come from the caller using `split_inclusive('\n')` so CRLF offsets agree with
  tree-sitter byte offsets (do not sum `str::lines()` lengths).
- `RepoIndex::annotate_search_hits(&self, hits) -> SearchReport` plus a compact renderer.
- Never call `symbol_neighborhood_with_file` per hit, run a repo-wide resolution scan, or
  rebuild full-repo `file_by_path` / `sym_by_id` / `syms_by_name` `HashMap`s on every
  `grep` call (allocating `canonical_id()` strings across a 5k–10k file repo per `grep`
  would add unnecessary lock-hold latency). Instead:
  - Look up only the `K` hit files via `binary_search_by` on sorted `self.files`.
  - Resolve `def` and `enclosing_symbol` locally within those `K` hit files.
  - Collect only the distinct `callee` / `type_name` strings appearing on hit lines (or
    reuse `RepoIndex.lookup`) when matching candidate target symbols.
- Per-hit classification order:
  1. enclosing symbol via span containment;
  2. `def` if the line is the symbol start (signature region);
  3. else `ref` for a `call`/`type_ref` whose `byte_offset` lies in the hit line,
     resolved through the existing match rules; attach the target symbol; only claim a
     target when resolution succeeds;
  4. else `text`.
- Preserve the row vocabulary and path/address conventions above.

Tests (module-level): def/ref/text/unindexed; import-scoped positive and negative cases
(same-named unrelated symbol not linked); qualified names (`AgentSession::new`,
`Cache::new`); CRLF and multi-byte lines; call byte offsets on multi-line calls.

### 2. Hit freshness API (`analysis-cache::RepoIndexCache`)

Add one public method to `RepoIndexCache` in `crates/analysis-cache/src/cache.rs`,
e.g.:

```rust
pub fn sync_stale_hit_paths(
    &mut self,
    repo: &Path,
    hits: &[(String, ContentHash)],
    max_stale: usize,
) -> Result<HitSyncOutcome>
```

The per-repo cache state, manifest, disk persistence, and lock-owning facade live in
`analysis-cache`; `code-analysis` stays a pure parsing/index layer and owns no cache
freshness orchestration. This method lives on `RepoIndexCache` alongside `is_warm`,
`reconcile_touched_paths`, `sync_paths`, and `get_cached_index`, delegating snapshot
updates to `SnapshotState`/`SnapshotState::sync_paths` through the existing single
per-repo state lock.

Behavior:

- If `!is_warm(repo)` -> `NotReady`; never call `get_or_refresh` from `grep`.
- When warm, call `reconcile_touched_paths(repo)` (targeted; keeps edit -> grep on the fast
  path).
- Compare each hit hash against the cached manifest entry (accessible from the composed
  snapshot state inside `analysis-cache`). Drop paths not in the manifest.
- Pre-filter to indexed paths so structural files (`.gitignore`, `Cargo.toml`) never reach
  the `is_structural_path` full-refresh branch in `sync_paths`.
- If mismatched count is non-zero and <= `max_stale` (recommended cap: `4`–`8` files),
  call `sync_paths` on only those paths. If over cap (bulk external change / branch
  switch), skip enrichment only for those stale files (rendering them as raw/unindexed
  lines) instead of parsing many files under the lock or discarding enrichment for
  clean hit files.
- Note: `sync_paths` always re-reads and re-hashes explicit paths, but unchanged files
  short-circuit parsing via `analyzed_hashes` and cause no disk-store writes. The hash
  pre-check avoids double-read and the per-call manifest clone in the common case.
- Preserve the refactor's runtime invariants: hashing happens outside the cache lock,
  freshness goes through the existing shared `SnapshotState`/`ParsedStateCache` and
  `sync_paths`, and the edit -> grep path still parses touched files once under one
  per-repo lock. No extra locks, clones, or separate parsed cache.

Tests (in `crates/analysis-cache/src/tests.rs`): unchanged -> zero parses, no disk write,
fresh annotations; one changed hit file -> reparsed and fresh; structural hit -> no
refresh; cold cache -> `NotReady` and cache stays cold; over-cap -> raw fallback for stale
files.

### 3. Wire into `grep` (`agent`)

- `tool_grep` takes `index_cache: &Mutex<RepoIndexCache>`; update the dispatch call in
  `tools/mod.rs`. No new tool parameters.
- During the walk: read bytes (`fs::read` + UTF-8 decode, preserving today's skip of
  non-UTF8) and record line byte spans for hits. Only compute `ContentHash` for
  repo-relative supported-language files within `MAX_INDEX_FILE_BYTES` (using the
  `FileClassifier` grep already builds) when the file actually has >= 1 hit (and skip
  hashing altogether if the cache is not warm). Hashing happens outside the cache lock.
- After the walk: lock briefly -> freshness API -> `get_cached_index` -> annotate -> release
  lock -> format. Any enrichment error falls back to today's raw output; enrichment never
  fails `grep`.
- Update schema description and system prompt to remove the `find_references` pointer.
- Update tests pinned to current output (`agent_tests.rs` line assertions, noise tip, exact
  truncation footer). Keep raw/scope guards for artifact paths, ignored files, unindexed
  files.
- Add integration tests: edit -> grep sees fresh annotations without waiting for watcher
  debounce; cold-cache grep returns raw output and does not warm the index unexpectedly;
  `include_ignored`/docs stay raw; limit footer preserved.

### 4. Retire `find_references`

- Remove from `tool_definitions`, `tool_is_mutating`, and dispatch.
- Remove the noisy-grep tip pointing to it and prompt references.
- Keep `find_references` as an unadvertised dispatcher alias to
  `symbol_neighborhood_with_file` for one release so persisted sessions replay; delete it
  later.
- Update/remove its tests and fixtures.

### 5. Validation

- Unit and integration tests above.
- Perf harness (ignored test or small example, run in release) on this repo and a synthetic
  5-10k-file repo:
  - raw grep vs hash-check vs sync-all vs sync-stale for K = 1/10/100 hit files;
  - post-edit single stale file (parse + disk apply cost);
  - 8-16 concurrent read-tool batch to confirm lock hold is noise;
  - cold path identical to today.
- Acceptance: unchanged-hit overhead is one BLAKE3 over already-read bytes plus manifest
  lookups; zero `sync_paths` calls in the common case.
- Manual smoke in the app: identifier query, comment phrase, regex, ignored include,
  docs-only query, edit-then-grep, fresh session before warmup.

## Open decisions (with recommendations)

1. Header/totals under `limit`: counts of returned hits (`showing N`) vs continuing to
   count all matches. **Recommended for v1:** counts of shown hits (preserve early exit).
2. Stale cap value and over-cap policy: **Recommended:** small cap (`4`–`8` files) with
   per-file raw/unindexed fallback for stale files over cap (keeps clean hit files enriched
   without stalling under the lock).
3. Persisted-session compatibility: **Recommended:** keep `find_references` as an
   unadvertised dispatcher alias for one release so persisted sessions replay cleanly.
4. Header line: **Recommended:** keep the summary header line for immediate signal.

## Files touched

- `crates/code-analysis/src/search.rs` (new), `crates/code-analysis/src/lib.rs`
- `crates/analysis-cache/src/cache.rs` (`sync_stale_hit_paths` freshness API),
  `crates/analysis-cache/src/tests.rs` (freshness tests)
- `crates/agent/src/tools/search.rs` (`tool_grep`)
- `crates/agent/src/tools/mod.rs` (dispatch/signature, `tool_is_mutating`)
- `crates/agent/src/tools/schema.rs` (tool descriptions)
- `crates/agent/src/session.rs` (system prompt; test fixtures)
- `crates/agent/tests/agent_tests.rs` (updated + new tests)
