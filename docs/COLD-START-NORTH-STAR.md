# Cold-Start Agent Context — North Star & Design Principles

## North Star: Zero-Fumble Cold Start

In an ideal world, **Topo Code** hands an agent *exactly* the context it needs on turn 0—so turn 1 goes straight to targeted `read_symbol` or `edit` calls instead of `glob` → `grep` → `read` fishing.

Perfect omniscience upfront isn't possible (especially for vague prompts or runtime-only behavior), but it is the north star we measure `RepoIndex::prime` and `<repo_brief>` against. Every cold-start change should move the needle on:

1. **Orientation:** Does the agent immediately know what packages exist, how they depend on each other, and where execution enters?
2. **Working-Set Precision:** Are the top symbols actually relevant to the task, or polluted by generic names (`new`, `default`, `clone`, `render`) and single-file dominance?
3. **Actionable Next Steps:** If the brief isn't enough, does it point the agent to the exact symbol IDs and package names to drill into next?
4. **Latency & Cache Stability:** Does `<repo_brief>` stay fast (<20ms on a warm index) and live in the system prompt so multi-turn KV/prompt caching stays intact?

---

## Architecture: Three Layers Within a Hard Line Budget

`RepoIndex::prime` (`crates/topos-core/src/explore.rs`) renders a budgeted `<repo_brief>` injected once at session initialization (`crates/topos-agent/src/session.rs`):

1. **Layer 1 — Architecture:**
   Package map (with manifest descriptions), cross-package dependency edges, and true entry points (`main`, `run`, `serve`, CLI command enums, MCP/HTTP servers).
2. **Layer 2 — Task Working Set:**
   Top task-relevant symbols ranked by lexical match × Personalized PageRank (PPR) centrality, showing signature, compact callers/callees, and a bounded source snippet.
   - Diversity matters: cap how many symbols a single file can claim, and skip trivial 1-line declarations (`pub mod foo;`) so related files (`store.rs`, `checkpoint.rs`, etc.) aren't crowded out.
3. **Layer 3 — Next Steps:**
   Reserve budget for concrete `read_symbol(symbol=...)`, `repo_outline(package=...)`, and `grep(...)` hints so they are never truncated away.

---

## Division of Labor: Deterministic Graph vs. LLM Magic

Keep the cold-start hot path **deterministic and fast**, and reserve LLM/semantic techniques for places where static analysis cannot reach:

### 1. Deterministic Structural Intelligence (`topos-core`, <20ms) — *Precision*
Static analysis owns symbol disambiguation, reference counts, and graph topology:
- **Qualifier & import scoping:** Match callers using `call.qualifier` (e.g. `AgentSession::new` vs. `TauriAppState::new`) and `import_matches_file`—the same scoping already used by `symbol_neighborhood_with_file`. Never attribute every `.new()` in the repo to one type.
- **IDF / ambiguity weighting:** Weight PPR edges and reference boosts by inverse ambiguity (e.g. `1 / defs.len()` or `ln(N / df)`) instead of raw reference counts or binary cutoffs. Common method names (`new`, `default`, `from`, `clone`) naturally collapse to near-zero signal without hardcoded stopword lists.

### 2. Cached Index-Time Semantics (Future, 0ms at prompt time) — *Recall*
Do **not** add a pre-flight LLM call on the hot path before turn 1 just to pick files or disambiguate names—that trades away TTFT latency for something static analysis does better.

Where LLM magic *can* help is **vocabulary bridging** when a user prompt uses product/UI language rather than code identifiers (e.g., *"the sidebar flickers when switching chats"* → `AgentPane`, `load_session`). The clean way to do this is **at index time** (stored in SQLite via `index_store.rs` and invalidated by file hash):
- Cache concise 1-line module/package purpose summaries when files are indexed.
- Match task query tokens against both symbol names *and* cached summaries inside `prime` at zero extra prompt-time latency.

---

## Evaluation Criteria for Changes

When iterating on `prime` or `<repo_brief>`:
- **Specific task test:** Does a concrete prompt (e.g., *"fix session persistence and checkpointing"*) surface symbols across all relevant modules (`session.rs`, `store.rs`, `checkpoint.rs`) with accurate callers?
- **Vague task test:** Does a generic prompt (e.g., *"fix the bug"*) still leave the agent with a useful architecture map and entry points rather than duplicating DTO structs across packages?
- **Budget test:** At the default `max_outline_lines` (`120`), are all three layers present, with no 0-line snippet stubs and `<= max_lines` total output?
