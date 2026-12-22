# Topo Code — Product & Interaction Direction

> **Design docs in this folder:**
> - **`INTERACTION_MODEL.md`** *(this file)* — Topo Code's product direction, application of the design language, two-panel workbench & Note interaction architecture, targeting gestures, session architecture, and v1 vs. future phasing.
> - **[`UI_DESIGN.md`](./UI_DESIGN.md)** — App-agnostic visual design, interaction design, and general UX direction (*Optical Functionalism*: materials, color system, geometry, typography, and aesthetic guardrails).

---

## 1. The Core Problem & Topo Code's Direction

Topo Code is an AI-assisted engineering workspace powered by codebase indexing. Today’s AI coding agents are fundamentally **1D text-log entities**—they read, reason, and emit linear text as fast as they think. Humans are **2D spatial, embodied thinkers** who understand structure visually at a glance and think far faster than they type.

Most AI IDEs feel like a bolted-on kludge because they force the human to crawl into the agent’s 1D habitat: mentally unwrapping a spatial codebase into chat prose, waiting for the agent to act, then switching back to code or flat diffs to verify whether the seams line up.

Topo Code resolves this by applying **Optical Functionalism** ([`UI_DESIGN.md`](./UI_DESIGN.md)) across **two synchronized layers** inside a **two-panel workbench** (Main panel: `Changes` / `Code` / `Docs`; Right panel: `Notebook`):

- **The Instrumentation Layer (`Changes`, `Code`, `Docs`) → Precision Optics & Swiss Cartography:** Live editable code, structural Change Groups, project docs, and LSP signals. Interactive controls evoke calibrated scientific and drafting instruments, while static structure and orientation borrow cartographic clarity.
- **The Note Layer (AI Interaction & Marginalia) → Shared Lab Notes on the Bench:** Rather than forcing the engineer to leave their workbench and walk into another room to describe their screen to an assistant, AI interaction lives as a **shared annotation and notebook layer** floating cleanly on top of the instrumentation. You leave concise **Notes** *right on the work in front of you*, and your assistant follows up in place—while a chronological **Notebook** stays continuously synced in the right panel.

> **Plainspoken labels over costume:** Treat optics, cartography, and lab notebooks as *behavioral and visual north stars*, not literal UI copy. Use words engineers immediately understand (`Changes`, `Code`, `Docs`, `Notes`, `Notebook`, `Scale`) rather than literal hardware/cartography cosplay (`Specimen Stage`, `Turret`, `Ref · 01`), and ensure every visual cue encodes real data.

### Core Emotional Truths
Every workflow in Topo Code should communicate three feelings:
1. **Calm at AI speed:** Even when an agent works at breakneck pace across many files, the workspace stays spatially stable, structured, and under your control.
2. **Genuine understanding:** You can see *what* changed, *why* it changed, and *what it affects*—empowering you to extend, refactor, debug, or edit by hand with confidence.
3. **Flow state:** Switching between thinking, reviewing, editing, and following links feels fast, kinetic, and genuinely satisfying.

---

## 2. Three Starting Points, One Loop

Engineers naturally work while looking at one of three substrates. Topo Code lets users jump cleanly from any of them into an understandable change:

1. **Code & Structural Review** *(shared with the agent)*
   Anchor directly to symbols, lines, diff hunks, Change Groups, or your own live uncommitted manual edits (*"propagate this pattern to callers"*).
2. **Docs, Plans & Conversational Text** *(shared with the agent)*
   Treat Markdown specs, roadmaps, design docs, and brainstorming threads as first-class workbench views. Highlighting a requirement or decision jumps straight into a Note—preserving the link back to the spec.
3. **External Output / Running Program** *(asymmetric—the human sees/feels what the agent often cannot)*
   Provide zero-friction evidence capture (paste logs, stack traces, or UI captures into the Notebook) so the agent can locate and explain the root cause on the responsible code before editing, avoiding blind guesswork.

---

## 3. Global Targeting Gestures

AI interaction should feel ambient and universal—closer to LSP or Figma’s comment tool than a bolted-on right-click menu or static per-element `Ask AI` buttons. **Every primary workspace surface is noteable** (`Changes`, `Code`, and `Docs`) through two primary gestures:

### 3.1 Universal Text Selection
- Highlight **any text** in `Changes`, `Code`, or `Docs`—code spans, diff lines, or doc requirements.
- A single, whisper-quiet **`⌖ Note`** popup appears **to the left of the selected text** (overlapping the line-number gutter, which is easily inferred from surrounding context rather than obscuring code above or below), paired with a global shortcut (`Ctrl/⌘ + .`, which also anchors at the current cursor position without requiring a selection).
- Triggering it opens the **Command Aperture** anchored to that exact quote and its enclosing semantic container (symbol, hunk, or doc section).

### 3.2 Aim Mode (Double-Tap `Shift`)
- **Double-tap `Shift`** anywhere (two clean `Shift` taps with no intervening keys, or click the top-bar `⌖ Aim` switch; `Esc` exits) to enter **Aim Mode** without colliding with OS shortcuts, `AltGr`, `Ctrl/⌘ + Click` Go to Definition, or typing in CodeMirror.
- As the pointer moves across the workspace, a hairline viridian bracket snaps semantically to the object under the cursor—similar to DevTools element inspection, but snapped to Topo Code’s structural hierarchy (`line → hunk → Change Group`, `symbol`, `doc item`).
- **Scope stepping:** Keyboard stepping (`↑` / `↓`) widens or narrows the semantic bracket (`line ↔ hunk ↔ group`).
- **Click once** to open the **Command Aperture** anchored directly to that object.

### 3.3 The Command Aperture (`Target → Steer`)
When triggered via selection or aiming, a compact floating input snaps near the target with:
- One or more **anchor pills** showing the exact structural context already attached (so prompts shrink from 50-word paragraphs to 4-word directives).
- **One unified agent mode** with access to all tools (no `Ask` | `Change` toggle for v1—keeps scope clean, avoids tool-schema/prefix churn, and lets the agent freely use `shell`, compiler checks, or edits as appropriate to the user's directive).

---

## 4. Floating Notes & The Two-Panel Workspace

Real engineering happens on 13–16" laptops as well as wide monitors. Topo Code uses a disciplined **two-panel layout** to maximize horizontal room for code and diffs:
1. **Main panel:** switches cleanly between **`Changes`**, **`Code`**, and **`Docs`** (no `Map` view, and no permanent third sidebar squeezing laptop viewports). The Main panel commands visual calm and prominence.
2. **Right panel:** the always-accessible **Notebook**, collapsible to a slim strip or widened for brainstorming, sitting slightly quieter in contrast until focused.

### 4.1 Two Note Types: Pinned Notes vs. Non-Pinned Notes
Every Note (`N01`, `N02`, …) is a standalone session with **one clear home**, avoiding dual-panel ownership conflicts:
- **Pinned Notes (live strictly on the main canvas):** Created from `Changes`, `Code`, or `Docs` via selection or Aim Mode. They float as elevated, **strictly 1-level-deep** plates *over* code, diffs, and docs (anchored visually to the target line, hunk, or span) without reflowing text or disturbing CodeMirror virtualization and scroll positions.
  - Each floating plate supports **inline replies** (`Reply…` directly at the bottom of the plate), a compact scrollable conversation window with a local expand/collapse size toggle for longer threads, and a collapsible inline tool-trace disclosure (`▸ 5 tool calls · 6.2s`) so you can inspect agent activity without leaving the canvas.
  - v1 does not allow anchoring a new Note onto another Note; follow-ups on a Pinned Note happen directly inside that floating plate.
  - Code edits act directly on the **Instrumentation Layer**—repainting diffs, updating Change Groups, or editing code—while keeping the floating Note anchored as the rationale and receipt.
- **Non-Pinned Notes (live in the Notebook):** Created directly from the **Notebook** for freeform architectural discussion, rough plans, or pasting external logs and stack traces. Because Non-Pinned Notes live in the right panel and Pinned Notes live on the main canvas, the two never fight over the same panel.

### 4.2 The Always-Accessible Notebook (Branch-Scoped)
The **Notebook** sits in the right panel—scoped to the current git branch / worktree (with prior branches accessible as an archive). It uses a **two-state layout** modeled on Figma's comment panel and an Inbox/Logbook split—avoiding clumsy session-CRUD sidebars or browser-tab clutter:

1. **Notebook Index (default view):**
   - **Open Notes list:** Shows all currently unresolved Notes on the branch—both **Pinned** (`⌖ solver.rs:44`) and **Non-Pinned**—with live running/error status and concise previews.
     - **Clicking a Pinned Note** navigates the main panel straight to its pinned location (switching to `Changes`, `Code`, or `Docs` as needed, recording your previous spot in the bottom **Trail** so `Alt + ←` springs back) and expands/focuses the floating Note plate right there. The Notebook stays on the Index so you can step cleanly through multiple pinned review notes. *(If an old/resolved Pinned Note's anchor or file no longer exists, it falls back gracefully to a read-only transcript in the Notebook with an `"Anchor no longer exists"` notice.)*
     - **Clicking a Non-Pinned Note** opens it cleanly in the Focused Non-Pinned Note view inside the Notebook without moving the main panel.
   - **Old Notes (`Resolved / Earlier`):** Folded neatly below the Open list (or switched via an `Open | All` control + quick search) and grouped under **git commit dividers**, keeping active work clean without manual session deletion.
   - **Pinned `New Note…` composer:** Always ready at the bottom of the Index—typing and submitting automatically creates a new **Non-Pinned Note** and opens it immediately.
2. **Focused Non-Pinned Note view:**
   - Dedicated full-height conversation view (`← Notes` back button, Note ID/title, `Done ✓` archive latch, `+ New` control, scrollable transcript + collapsible tool traces, and `Reply…` at the bottom).
   - **Conditional live activity strip:** Appears right under the header *only* when other Notes are actively running or need attention (e.g., `● N02 solver.rs · running` · `■ N03 wal.rs · conflict`). Clicking a pinned pill jumps the main panel to that pin *without closing your open Non-Pinned Note*; clicking another non-pinned pill switches threads while preserving background runs and unsent drafts.

### 4.3 Clutter Control (The Tracing-Paper Lifecycle)
To prevent floating Notes from turning code and diffs into a messy corkboard, Pinned Notes follow a clean **visual lifecycle** (purely for human clutter control in v1—not an automatic context-injection signal to other Notes):
1. **Active:** Expanded cleanly as a floating plate at the anchor while in focus.
2. **Tucked:** Folded down to a quiet viridian margin marker (`◎`) on the anchored line or hunk—keeping code unobstructed and one click to reopen.
3. **Resolved:** Cleared from the live canvas once verified or superseded, and filed cleanly under `Resolved / Earlier` in the Notebook (matching the `Done ✓` archive latch on Non-Pinned Notes).

A single mechanical toggle (**`Notes`**) in the top bar lifts or restores the entire Note layer off the glass instantly.

### 4.4 Agent Feedback & Runtime Lifecycle
The agent produces its natural linear stream (reasoning, tool calls, edits, and concise final prose—prompted for brevity globally, with **no bespoke structured output schema** and **no secondary summarizer LLM**). Topo Code routes runtime signals to the right surface deterministically from what the runtime directly observes:
- **Layer routing:**
  - **What changed** routes to the **Instrumentation Layer** (Change Groups, Code diff gutters) tagged with the turn's provenance (`N01`).
  - **Pinned Note output** renders directly inside the floating **Note** plate at the anchor (compact scrollable window with local expand/collapse toggle, inline collapsible tool trace, inline `Reply…` box, and parsed cyanotype jump chips `path:line` / resolved symbols).
  - **Non-Pinned Note output** streams and settles cleanly inside the **Notebook's** Focused Non-Pinned Note view with collapsible tool traces.
- **In-Flight (*Calm at AI Speed*):** On dispatch, a Pinned Note opens with a quiet tabular status line (`reading wal.rs · 4 tools · 6.2s`, `Cancel`) while structural diff recomputation is debounced during multi-edit bursts; its live status also mirrors in the Notebook Index / live activity strip. The agent **never** switches views or hijacks scroll.
- **Settled Receipts & Non-Local Impact:** Local answers settle in the Note with parsed jump chips to distant causes (`→ wal.rs:88`). Multi-file edits attach a deterministic **Scope Receipt** (`Updated 3 Change Groups · +42 −11`) built strictly from observed tool edits and `change-analysis`, plus progress-aware LSP diagnostic state (no automatic test-runner badges and no per-turn Revert action).
- **Blocked & Error States (Signal Red):** Human-edit collisions (`Keep mine` / `Inspect agent diff`) and failed/errored turns surface as signal-red flagged states directly on the Note (and mirrored in the Notebook Index / live activity strip) so the user can resolve them immediately in context.
- **Anchor Continuity:** Pinned Notes anchor primarily by `(file, symbol, content fingerprint, line)` rather than relying solely on ephemeral projected Change Group IDs, so subsequent edits do not cause notes to drift or orphan.

---

## 5. Note & Agent Session Architecture

Rather than prematurely engineering a single, uninterrupted branch-wide LLM context with speculative retrieval heuristics, **v1 treats each Note as its own `AgentSession`**. Evidence-based mechanisms for sharing context across Notes will be designed later once real usage traces show where isolation actually hurts.

### 5.1 One Note, One Session
Every Note (`N01`, `N02`, …)—whether anchored to a target in `Changes`/`Code`/`Docs` or created automatically by chatting in the Notebook—maps 1:1 to a persisted `AgentSession`:
- **Clean, honest boundaries:** Each Note owns its own message history (`Vec<ChatMessage>`), tool telemetry, anchor metadata (if anchored), lifecycle state (`Active` | `Tucked` | `Resolved`), and deterministic Scope Receipts.
- **Follow-ups stay in the Note:** Iterative clarification, pushback, or follow-up work on a task happens by continuing inside that existing Note rather than relying on implicit cross-Note memory.
- **No cross-Note context injection in v1:** Fresh Notes start cleanly from their anchor/prompt and inspect live repository truth via tools. This eliminates cross-task context pollution, avoids invisible context-rotation boundaries, and lets independent Notes run without waiting on a single shared transcript.

### 5.2 Single Tool Schema & Prefix-Stable Prompt Caching
- **Unchanging tool prefix:** Because v1 uses a single unified mode with all tools, the `tools` schema prefix stays byte-identical across every turn—eliminating mode-switch cache misses and avoiding fighting model tool-use priors.
- **Never mutate a hot KV prefix:** Inside an active Note session, earlier tool outputs and superseded file reads are **left untouched** while the prefix is live so KV prompt caching hits at full efficiency. Pruning or compacting older observations happens **only at the session's compaction boundary**, never mid-stream inside a hot prefix.

### 5.3 Live Human-Edit Sync
- Whenever the user hand-edits a file in `Code` between turns of an ongoing Note session, the next turn can append a concise `<human-edits>` delta to the end of the turn (preserving KV prefix caching) so the agent stays aware of manual work. Fresh Notes naturally read the current state on disk.

---

## 6. Omnidirectional Linking & Spatial Continuity

Users must be able to follow links from **any** area (Notebook, Changes, Hand-Editable Code, Docs) to **any other** without losing their bearings:

- **Shared Coordinate Sync:** Focusing a symbol, hunk, or Change Group quietly orients connected views (coordinate bar, provenance, Notebook links) around the same coordinate.
- **Bidirectional Provenance:** Notebook entries and Notes jump straight to Change Groups and code spans; conversely, every agent-touched Change Group or hunk carries an engraved provenance tag (`N01`) jumping back to the turn that motivated it.
- **Changes ↔ Code Continuity:** Switching between structured change review and hand-editing preserves focus on the exact symbol/line (with an optional diff overlay on editable code and live awareness of uncommitted human edits).
- **Non-Destructive Exploration Trail:** Multi-hop jumps (`Notebook N01 → Group 01 → solver.rs:44 → wal.rs:88`) record in a compact bottom breadcrumb **Trail** so users can investigate deeply and spring back with `Alt + ←`.
- **Satisfying Review Burn-Down:** Change Groups carry a mechanical **Verify** latch (folding verified groups to a single line and advancing focus) alongside collapsible cosmetic edits and ambient blast-radius cues.

---

## 7. Applying `UI_DESIGN.md` to Topo Code

Topo Code maps the app-agnostic visual and UX system in [`UI_DESIGN.md`](./UI_DESIGN.md) to its engineering surfaces as follows:

- **Enamel Accent Mapping:**
  - **Signal Red (Leica Carmine / Swiss Signal Red):** High-attention signals—active reticle triggers, feedback cycles, human-edit collisions, failed/errored turns, warnings/errors, and destructive markers.
  - **Cyanotype / Survey Blue:** Data flow, callers/callees, cross-surface links, and parsed `path:line` or resolved symbol jump chips.
  - **Optical Viridian:** The Note layer, Aim Mode brackets, anchored answers, tucked margin markers (`◎`), and structural contours.
- **Coexisting with Syntax Highlighting, Diffs & LSP Diagnostics:**
  - Because syntax-highlighted code and diffs already introduce color into the primary canvas, differentiate floating **Notes** primarily by **material, elevation, and geometry** (distinct matte plate surface, crisp machined rim, header bar) rather than relying on Viridian hue alone to separate them from diff-addition green.
  - Render **code diff additions and deletions** with calm, low-saturation washes and crisp gutter hairlines tuned separately from enamel UI flags—so review hunks, LSP diagnostics (red errors, muted amber warnings), and floating Notes remain immediately distinguishable at a glance.
- **Typographic Registers & Calibrated Telemetry:**
  - Visually separate *raw system data* (code, symbols, diffs), *structural chrome* (engraved labels, datum strips, calibrated units like `LN 42`, `3 CALLERS`), and *Note prose* (clean sans typography with crisp inline code chips and cyanotype symbol jumps).
- **Progressive Disclosure & Continuous Depth:**
  - Keep primary toolbars and stages clean by default, surfacing deeper diagnostics, layer filters, cosmetic folds, and raw agent tool logs on demand.
  - Support newcomers and power users in the same instrument—from high-level Change Groups and floating Notes down to line-by-line editing, LSP references, and raw agent telemetry.

### Topo Code Anti-Patterns to Avoid
In addition to the general anti-patterns in [`UI_DESIGN.md`](./UI_DESIGN.md):
- **No "Two Separate Labs" round-tripping:** Never force users to leave code or diffs to narrate their screen in a disconnected chat sidebar, or teleport inline AI actions away from the user's point of focus.
- **No bolted-on right-click AI menus:** AI interaction must feel like an ambient, symmetric layer across `Changes`, `Code`, and `Docs`—not a buried context-menu escape hatch.
- **No corkboard clutter:** Floating Pinned Notes must stay strictly 1-level deep and tuck/collapse cleanly so code and diffs remain readable over long sessions.

---

## 8. Phasing: v1 Foundation vs. Future Explorations

To keep the initial implementation fast, reliable, and uncluttered while preserving room to grow:

### v1 Foundation (Build First)
- **Two-panel workbench:** Main panel (`Changes` / `Code` / `Docs`) + collapsible right `Notebook` panel (no `Map`, no third sidebar).
- **Universal text-selection anchoring** across `Changes`, `Code`, and `Docs`—with the quiet `⌖ Note` popup positioned **to the left of the selection** (over the line-number gutter) plus `Ctrl/⌘ + .`.
- **Aim Mode (Double-tap `Shift` / top-bar `⌖ Aim`)** with click-to-snap semantic targeting across `Changes`, `Code`, and `Docs` and `↑` / `↓` scope stepping (`Esc` to exit).
- **Pinned Notes on the main canvas:** Unified Command Aperture (single mode with all tools) spawning **floating, 1-level-deep Pinned Notes** strictly on the canvas—with compact scrollable conversation body, local expand/collapse size toggle, collapsible inline tool trace, inline `Reply…` box, global brevity prompting (no bespoke output schema), debounced diff/code repainting, deterministic Scope Receipts from observed edits, and parsed `path:line` jump chips.
- **Two-state branch-scoped Notebook (`1 Note = 1 Session`):** Notebook Index listing Open Notes (clicking a Pinned Note jumps the main panel to its pin via Trail; clicking a Non-Pinned Note opens it in the Notebook), folded `Resolved / Earlier` history grouped by git commit dividers, pinned `New Note…` composer at the bottom, and a Focused Non-Pinned Note view with a conditional live activity strip for switching between concurrent in-progress Notes without losing drafts.
- **Calm runtime feedback & error handling:** compact in-flight note status, progress-aware LSP diagnostics, and signal-red conflict / error states (no automatic test badges, no per-turn Revert), plus prefix-stable KV caching and live `<human-edits>` sync within each Note session.
- **Active / Tucked (`◎`) / Resolved** visual note lifecycle + master `Notes` layer switch.
- **Omnidirectional linking**, provenance chips, non-destructive bottom **Trail**, and smooth `Changes` ↔ `Code` transitions with live manual-edit awareness.

### Future Explorations (Defer Until v1 Feels Great)
- **Evidence-based cross-Note context sharing** (e.g., pull-based `notebook_read`/`notebook_search` tools over SQLite/FTS5, explicit `@N01` references, or Seed Packets / topology-matched note injection—built only after empirical usage traces show where per-Note isolation falls short).
- **Continuing a Note from a new provenance-tagged anchor** (when targeting a hunk or Change Group already tagged with `N01`, offering a lightweight option in the Command Aperture to attach the new anchor and continue `N01` instead of starting a fresh Note).
- **Targeting & quoting inside Notes** (highlighting text inside an AI Note to quote-reply in that Note's session or fork a branched Note, and targeting note cards in Aim Mode).
- **Concurrent read-only forks** (spawning parallel side-queries from a cached Note session prefix without blocking an in-flight turn).
- **Agent-placed secondary notes (`flag_seam`)** allowing the agent to drop signal-red warning pins onto unanchored files or symbols it notices during a run.
- **Multi-pin chaining (`Shift + Click` → `① ② ③`)** to tie multiple cross-file coordinates into a single relational Note.
- **Annotated screenshot markup** (drawing boxes/callouts directly on captured desktop/web UI renders).
- **Push-to-talk voice + cursor targeting** (*speaking while pointing* to bypass typing entirely).

---

## 9. Topo Code Verification Checklist

Alongside the general checklist in [`UI_DESIGN.md`](./UI_DESIGN.md), verify every Topo Code screen or component against:

1. **Direct floating Note flow:** Can users target `Changes`, `Code`, or `Docs` directly and receive 1-level-deep floating follow-ups over content (without reflowing code/diffs or teleporting to a separate chat), while the Notebook stays immediately accessible and synced in the right panel?
2. **Omnidirectional orientation:** Can users jump cleanly between Notebook entries, Change Groups, hand-editable Code, and Docs—and spring back via the bottom Trail without losing their place?
3. **Collision-free engineering layers:** Is there clean material and color separation between floating Notes, enamel UI signals, syntax highlighting, calm diff washes, and LSP diagnostics?
4. **Two-panel laptop discipline & clutter control:** Does the two-panel layout preserve generous room for code and diffs on 13–16" screens, and do Pinned Notes tuck cleanly to quiet margin markers (`◎`) or lift wholesale via the `Notes` toggle?
