# Topo Code — Product & Interaction Direction

> **Design docs in this folder:**
> - **`INTERACTION_MODEL.md`** *(this file)* — Topo Code's product direction, application of the design language, two-panel workbench & Task interaction architecture, targeting gestures, session architecture, and v1 vs. future phasing.
> - **[`UI_DESIGN.md`](./UI_DESIGN.md)** — App-agnostic visual design, interaction design, and general UX direction (*Optical Functionalism*: materials, color system, geometry, typography, and aesthetic guardrails).

---

## 1. The Core Problem & Topo Code's Direction

Topo Code is an AI-assisted engineering workspace powered by codebase indexing. Today’s AI coding agents are fundamentally **1D text-log entities**—they read, reason, and emit linear text as fast as they think. Humans are **2D spatial, embodied thinkers** who understand structure visually at a glance and think far faster than they type.

Most AI IDEs feel like a bolted-on kludge because they force the human to crawl into the agent’s 1D habitat: mentally unwrapping a spatial codebase into chat prose, waiting for the agent to act, then switching back to code or flat diffs to verify whether the seams line up.

Topo Code resolves this by applying **Optical Functionalism** ([`UI_DESIGN.md`](./UI_DESIGN.md)) across **two synchronized layers** inside a **two-panel workbench** (Main panel: `Changes` / `Code`; Right panel: `Tasks`):

- **The Instrumentation Layer (`Changes`, `Code`) → Precision Optics & Swiss Cartography:** Live editable code, structural Change Groups, and LSP signals. Interactive controls evoke calibrated scientific and drafting instruments, while static structure and orientation borrow cartographic clarity.
- **The Task Layer (AI Interaction & Marginalia) → Active Tasks on the Bench:** Rather than forcing the engineer to leave their workbench and walk into another room to describe their screen to an assistant, AI interaction lives as a **shared task and annotation layer** floating cleanly on top of the instrumentation. You anchor concise **Tasks** *right on the work in front of you*—or spin up parallel workers—and your assistant follows up in place, while the **Tasks** panel stays continuously synced on the right.

> **Plainspoken labels over costume:** Treat optics and cartography as *behavioral and visual north stars*, not literal UI copy. Use words engineers immediately understand (`Changes`, `Code`, `Tasks`, `Scale`) rather than literal hardware/cartography cosplay (`Specimen Stage`, `Turret`, `Ref · 01`), and ensure every visual cue encodes real data.

### Core Emotional Truths
Every workflow in Topo Code should communicate three feelings:
1. **Calm at AI speed:** Even when an agent works at breakneck pace across many files, the workspace stays spatially stable, structured, and under your control.
2. **Genuine understanding:** You can see *what* changed, *why* it changed, and *what it affects*—empowering you to extend, refactor, debug, or edit by hand with confidence.
3. **Flow state:** Switching between thinking, reviewing, editing, and following links feels fast, kinetic, and genuinely satisfying.

---

## 2. Starting Points, One Loop

Engineers naturally work while looking at code or external runtime output. Topo Code lets users jump cleanly from either into an understandable change:

1. **Code & Structural Review** *(shared with the agent)*
   Anchor directly to symbols, lines, diff hunks, Change Groups, or your own live uncommitted manual edits (*"propagate this pattern to callers"*).
2. **External Output / Running Program** *(asymmetric—the human sees/feels what the agent often cannot)*
   Provide zero-friction evidence capture (paste logs, stack traces, or UI captures into the Tasks panel) so the agent can locate and explain the root cause on the responsible code before editing, avoiding blind guesswork.

---

## 3. Global Targeting Gestures

AI interaction should feel ambient and universal—closer to LSP or Figma’s comment tool than a bolted-on right-click menu or static per-element `Ask AI` buttons. **Every primary workspace surface is targetable** (`Changes` and `Code`) through two primary gestures:

### 3.1 Universal Text Selection
- Highlight **any text** in `Changes` or `Code`—code spans or diff lines.
- A single, whisper-quiet **`⌖ Task`** popup appears **at the selected line's left margin** (overlapping the line-number gutter, which is easily inferred from surrounding context rather than obscuring code above, below, or earlier on the line), paired with a global shortcut (`Ctrl/⌘ + .`, which also anchors at the current cursor position without requiring a selection).
- Triggering it opens the **Command Aperture** anchored to that exact quote and its enclosing semantic container (symbol or hunk).

### 3.2 Aim Mode (Double-Tap `Shift`)
- **Double-tap `Shift`** anywhere (two clean `Shift` taps with no intervening keys, or click the top-bar `⌖ Aim` switch; `Esc` exits) to enter **Aim Mode** without colliding with OS shortcuts, `AltGr`, `Ctrl/⌘ + Click` Go to Definition, or typing in CodeMirror.
- As the pointer moves across the workspace, a hairline viridian bracket snaps semantically to the object under the cursor—similar to DevTools element inspection, but snapped to Topo Code’s structural hierarchy (`line → hunk → Change Group`, `symbol`).
- **Scope stepping:** Keyboard stepping (`↑` / `↓`) widens or narrows the semantic bracket (`line ↔ hunk ↔ group`).
- **Click once** to open the **Command Aperture** anchored directly to that object.

### 3.3 The Command Aperture (`Target → Steer`)
When triggered via selection or aiming, a compact floating input snaps near the target with:
- One or more **anchor pills** showing the exact structural context already attached (so prompts shrink from 50-word paragraphs to 4-word directives).
- **One unified agent mode** with access to all tools (no `Ask` | `Change` toggle for v1—keeps scope clean, avoids tool-schema/prefix churn, and lets the agent freely use `shell`, compiler checks, or edits as appropriate to the user's directive).

---

## 4. Floating Tasks & The Two-Panel Workspace

Real engineering happens on 13–16" laptops as well as wide monitors. Topo Code uses a disciplined **two-panel layout** to maximize horizontal room for code and diffs:
1. **Main panel:** switches cleanly between **`Changes`** and **`Code`** (no `Docs` view, no `Map` view, and no permanent third sidebar squeezing laptop viewports). The Main panel commands visual calm and prominence.
2. **Right panel:** the always-accessible **Tasks** panel, collapsible to a slim strip or widened for brainstorming, sitting slightly quieter in contrast until focused.

### 4.1 Two Task Types: Pinned Tasks vs. Non-Pinned Tasks
Every Task is a standalone session with **one clear home**, avoiding dual-panel ownership conflicts:
- **Pinned Tasks (live strictly on the main canvas):** Created from `Changes` or `Code` via selection or Aim Mode. They float as elevated, **strictly 1-level-deep** plates *over* code and diffs (anchored visually to the target line, hunk, or span) without reflowing text or disturbing CodeMirror virtualization and scroll positions.
  - **At most one open floating plate at a time:** opening or focusing a Pinned Task closes any other open plate—keeping code legible and eliminating overlapping plates.
  - Each floating plate supports **inline replies** (`Reply…` directly at the bottom of the plate), a compact scrollable conversation window with a local expand/collapse size toggle for longer threads, and a collapsible inline tool-trace disclosure (`▸ 5 tool calls · 6.2s`) so you can inspect agent activity without leaving the canvas.
  - v1 does not allow anchoring a new Task onto another Task; follow-ups on a Pinned Task happen directly inside that floating plate.
  - Code edits act directly on the **Instrumentation Layer**—repainting diffs, updating Change Groups, or editing code—while keeping the floating Task anchored as the rationale and receipt.
- **Non-Pinned Tasks (live in the Tasks panel):** Created directly from the **Tasks** panel for freeform architectural discussion, rough plans, or pasting external logs and stack traces. Because Non-Pinned Tasks live in the right panel and Pinned Tasks live on the main canvas, the two never fight over the same panel.

### 4.2 The Always-Accessible Tasks Panel (Repo-Scoped)
The **Tasks** panel sits in the right panel—scoped to the current repository (no branch scoping or branch archives). A detented **`Open | Resolved`** switch in the Tasks header toggles between active work and resolved history, keeping concurrent agents visible at a glance without adding a third sidebar or browser-tab clutter:

1. **`Open` view (default, two vertically stacked sections):**
   - **Top section (Open & Running Tasks list — ~30% of pane height):**
     - Lists all currently ongoing (running) and unresolved Tasks in the repo—both **Pinned** (`⌖ solver.rs:44`) and **Non-Pinned**—as compact, scrollable rows with live running/error status and concise `summary` titles. Targeting ~30% of the pane height lets larger displays comfortably monitor many parallel agents without stealing horizontal width.
     - **Clicking a Pinned Task** navigates the main panel straight to its pinned location (switching to `Changes` or `Code` as needed, recording your previous spot in the bottom **Trail** so `Alt + ←` springs back) and opens the floating Task plate right there (closing any previously open plate), while the Tasks list stays visible. *(If an old/resolved Pinned Task's anchor or file no longer exists, the Task is simply unanchored and falls back to a read-only transcript in the Tasks panel with an `"Anchor no longer exists"` notice.)*
     - **Clicking a Non-Pinned Task** selects it and displays it in the bottom section without moving the main panel.
     - **`New Task` button:** Pinned at the bottom of the top list—clicking it clears the active selection to start a new unpinned Task in the bottom section.
   - **Bottom section (Task Output / New Task composer — ~70% of pane height):**
     - **When a Non-Pinned Task is selected:** Displays the selected Task's title (`summary`), `Done ✓` resolved latch, scrollable transcript with collapsible inline tool traces, and `Reply…` composer at the bottom—while other running/errored Tasks remain continuously visible above.
     - **When no Task is selected (or after clicking `New Task`):** Shows the fresh chat composer (`model` select + `effort` select + `Send` button) ready to create a new **Non-Pinned Task** immediately.
2. **`Resolved` view (`Open | Resolved` switch):**
   - Displays a vertically stacked list of resolved sessions sorted by recency (no git commit dividers).
   - Each row provides actions to **Unresolve** (reopening the session into the `Open` list and making it interactive again) or **permanently Delete** it (with safe confirmation).
   - **Read-only transcript peek:** Clicking a resolved row opens a read-only transcript preview in a lower section matching the `Open` view's bottom task output area, without chat/composer controls. Re-clicking the peeked row dismisses the peek.

### 4.3 Clutter Control (Resolved & The Tasks Toggle)
To prevent floating Tasks from turning code and diffs into a messy corkboard, v1 keeps Pinned Tasks simple (purely for human clutter control—not an automatic context-injection signal to other Tasks):
1. **Single-open plates:** Opening or focusing a Pinned Task closes any other open floating plate at its anchor, keeping code unobstructed and eliminating overlapping plates.
2. **Resolved:** Cleared from the live canvas once verified or superseded and moved cleanly to the **`Resolved`** view in the Tasks panel (`resolved_at`, matching the `Done ✓` resolved latch on Non-Pinned Tasks).

A single mechanical toggle (**`Tasks`**) in the top bar lifts or restores the entire Task layer off the glass instantly. Tucked margin markers (`◎`) and richer lifecycle states are deferred until real usage shows they are needed.

### 4.4 Agent Feedback & Runtime Lifecycle
The agent produces its natural linear stream (reasoning, tool calls, edits, and concise final prose—prompted for brevity and `path:line` references globally, with **no bespoke structured output schema** and **no secondary summarizer LLM**). Topo Code routes runtime signals to the right surface deterministically from what the runtime directly observes:
- **Layer routing:**
  - **What changed** routes to the **Instrumentation Layer** (Change Groups, Code diff gutters).
  - **Pinned Task output** renders directly inside the floating **Task** plate at the anchor (compact scrollable window with local expand/collapse toggle, inline collapsible tool trace, inline `Reply…` box, and parsed cyanotype `path:line` jump chips).
  - **Non-Pinned Task output** streams and settles cleanly inside the **Tasks** panel's bottom task output section with collapsible tool traces.
- **In-Flight (*Calm at AI Speed*):** On dispatch, a Pinned Task opens with a quiet tabular status line (`reading wal.rs · 4 tools · 6.2s`, `Cancel`) while structural diff recomputation is debounced during multi-edit bursts; its live status also mirrors in the `Open` Tasks list. The agent **never** switches views or hijacks scroll.
- **Settled Receipts & Non-Local Impact:** Local answers settle in the Task with parsed `path:line` jump chips to distant causes (`→ wal.rs:88`)—agents are prompted to emit `path:line` references, and if they occasionally use another format it simply stays plain text without harming anything. Multi-file edits attach a deterministic **Scope Receipt** (`Edited 3 files · +42 −11`) built strictly from observed tool edits (no LSP diagnostic state in Tasks, no automatic test-runner badges, and no per-turn Revert action).
- **Error & Blocked States (Signal Red):** Failed/errored turns (including tool errors when a write is blocked by a dirty editor buffer) surface as signal-red flagged states directly on the Task and mirrored in the `Open` Tasks list. File-level edit conflicts (`reload` / `keep-mine`) are owned by the `Code` editor buffer rather than duplicated inside the Task.
- **Obvious Anchors (No Edge-Case Engineering):** Pinned Tasks use straightforward anchors (`surface`, `file`, `line_start..line_end`, and optional `symbol` / `quote`). Do not engineer fuzzy re-anchoring heuristics for edge cases—if an obvious anchor no longer exists, the Task is simply unanchored and remains accessible as a transcript in the Tasks panel.

---

## 5. Task & Agent Session Architecture

Rather than prematurely engineering a single, uninterrupted repo-wide LLM context with speculative retrieval heuristics, **v1 treats each Task as its own `AgentSession`**. Evidence-based mechanisms for sharing context across Tasks will be designed later once real usage traces show where isolation actually hurts.

### 5.1 One Task, One Session
Every Task—whether anchored to a target in `Changes`/`Code` or created automatically by chatting in the Tasks panel—maps 1:1 to a persisted `AgentSession`:
- **Clean, honest boundaries:** Each Task owns its own message history (`Vec<ChatMessage>`), tool telemetry, anchor metadata (if anchored), resolved state (`resolved_at`), and deterministic Scope Receipts. Titles and previews reuse the existing session `summary` (no separate Task ID or title field).
- **Follow-ups stay in the Task:** Iterative clarification, pushback, or follow-up work happens by continuing inside that existing Task rather than relying on implicit cross-Task memory.
- **No cross-Task context injection in v1:** Fresh Tasks start cleanly from their anchor/prompt and inspect live repository truth via tools. This eliminates cross-task context pollution, avoids invisible context-rotation boundaries, and lets independent Tasks run without waiting on a single shared transcript.

### 5.2 Single Tool Schema & Prefix-Stable Prompt Caching
- **Unchanging tool prefix:** Because v1 uses a single unified mode with all tools, the `tools` schema prefix stays byte-identical across every turn—eliminating mode-switch cache misses and avoiding fighting model tool-use priors.
- **Never mutate a hot KV prefix:** Inside a running Task session, earlier tool outputs and superseded file reads are **left untouched** while the prefix is live so KV prompt caching hits at full efficiency. Pruning or compacting older observations happens **only at the session's compaction boundary**, never mid-stream inside a hot prefix.

---

## 6. Omnidirectional Linking & Spatial Continuity

Users must be able to follow links from **any** area (Tasks, Changes, Hand-Editable Code) to **any other** without losing their bearings:

- **Shared Coordinate Sync:** Focusing a symbol, hunk, or Change Group quietly orients connected views (coordinate bar, Task links) around the same coordinate.
- **Task-to-Code Linking:** Tasks jump straight to Change Groups and code spans via `path:line` jump chips and obvious anchors.
- **Changes ↔ Code Continuity:** Switching between structured change review and hand-editing preserves focus on the exact symbol/line (with lightweight gutter markers for changed lines and live awareness of uncommitted human edits—no inline diff overlay inside editable `Code`).
- **Non-Destructive Exploration Trail:** Multi-hop jumps (`Task title → Group 01 → solver.rs:44 → wal.rs:88`) record in a compact bottom breadcrumb **Trail** so users can investigate deeply and spring back with `Alt + ←`.

---

## 7. Applying `UI_DESIGN.md` to Topo Code

Topo Code maps the app-agnostic visual and UX system in [`UI_DESIGN.md`](./UI_DESIGN.md) to its engineering surfaces as follows:

- **Enamel Accent Mapping:**
  - **Signal Red (Leica Carmine / Swiss Signal Red):** High-attention signals—active reticle triggers, feedback cycles, failed/errored turns, warnings/errors, and destructive markers.
  - **Cyanotype / Survey Blue:** Data flow, callers/callees, cross-surface links, and parsed `path:line` jump chips.
  - **Optical Viridian:** The Task layer, Aim Mode brackets, anchored answers, and structural contours.
- **Coexisting with Syntax Highlighting, Diffs & LSP Diagnostics:**
  - Because syntax-highlighted code and diffs already introduce color into the primary canvas, differentiate floating **Tasks** primarily by **material, elevation, and geometry** (distinct matte plate surface, crisp machined rim, header bar) rather than relying on Viridian hue alone to separate them from diff-addition green.
  - Render **code diff additions and deletions** with calm, low-saturation washes and crisp gutter hairlines tuned separately from enamel UI flags—so review hunks, LSP diagnostics (red errors, muted amber warnings), and floating Tasks remain immediately distinguishable at a glance.
- **Typographic Registers & Calibrated Telemetry:**
  - Visually separate *raw system data* (code, symbols, diffs), *structural chrome* (engraved labels, datum strips, calibrated units like `LN 42`, `3 CALLERS`), and *Task prose* (clean sans typography with crisp inline code chips and cyanotype `path:line` jumps).
- **Progressive Disclosure & Continuous Depth:**
  - Keep primary toolbars and stages clean by default, surfacing deeper diagnostics, layer filters, cosmetic folds, and raw agent tool logs on demand.
  - Support newcomers and power users in the same instrument—from high-level Change Groups and floating Tasks down to line-by-line editing, LSP references, and raw agent telemetry.

### Topo Code Anti-Patterns to Avoid
In addition to the general anti-patterns in [`UI_DESIGN.md`](./UI_DESIGN.md):
- **No "Two Separate Labs" round-tripping:** Never force users to leave code or diffs to narrate their screen in a disconnected chat sidebar, or teleport inline AI actions away from the user's point of focus.
- **No bolted-on right-click AI menus:** AI interaction must feel like an ambient, symmetric layer across `Changes` and `Code`—not a buried context-menu escape hatch.
- **No corkboard clutter:** Floating Pinned Tasks must stay strictly 1-level deep, show at most one open plate at a time, and close cleanly so code and diffs remain readable over long sessions.

---

## 8. Phasing: v1 Foundation vs. Future Explorations

To keep the initial implementation fast, reliable, and uncluttered while preserving room to grow:

### v1 Foundation (Build First)
- **Two-panel workbench:** Main panel (`Changes` / `Code`) + collapsible right `Tasks` panel (no `Docs`, no `Map`, no third sidebar).
- **Universal text-selection anchoring** across `Changes` and `Code`—with the quiet `⌖ Task` popup positioned at the **selected line's left margin** (over the line-number gutter) plus `Ctrl/⌘ + .`.
- **Aim Mode (Double-tap `Shift` / top-bar `⌖ Aim`)** with click-to-snap semantic targeting across `Changes` and `Code` and `↑` / `↓` scope stepping (`Esc` to exit).
- **Pinned Tasks on the main canvas:** Unified Command Aperture (single mode with all tools) spawning **floating, 1-level-deep Pinned Tasks** strictly on the canvas (**at most one open plate at a time**; opening another closes the previous one)—with compact scrollable conversation body, local expand/collapse size toggle, collapsible inline tool trace, inline `Reply…` box, global brevity + `path:line` prompting (no bespoke output schema), debounced diff/code repainting, deterministic Scope Receipts from observed edits (`Edited N files · +X −Y`), and regex `path:line` jump chips.
- **Repo-scoped Tasks panel (`1 Task = 1 Session`):** Detented `Open | Resolved` switch in the Tasks header. The **`Open`** view splits vertically into a top section (~30% pane height) listing ongoing and unresolved Tasks with live running/error status, `summary` titles, and a bottom `New Task` button (clicking a Pinned Task jumps the main panel to its pin via Trail and opens its floating plate; clicking a Non-Pinned Task selects it below), plus a bottom section (~70% pane height) showing the selected Task's conversation timeline/composer or—when none is selected—a fresh chat composer (`model` + `effort` + `Send`). The **`Resolved`** view lists resolved sessions sorted by recency (no branch scoping, no git commit dividers) with **Unresolve** and permanent **Delete** actions, plus a click-to-toggle read-only transcript peek in the lower area.
- **Calm runtime feedback & error handling:** compact in-flight task status and signal-red error/blocked states (no LSP diagnostic state in Tasks, no Task-level conflict UI, no automatic test badges, no per-turn Revert), obvious anchors with graceful unanchored fallback, plus prefix-stable KV caching. File-level `reload` / `keep-mine` conflict handling lives on the `Code` editor buffer.
- **Resolved (`resolved_at`)** archive state (`Done ✓` / `Resolved`), single-open floating plate behavior, and master `Tasks` layer switch.
- **Omnidirectional linking**, non-destructive bottom **Trail**, and smooth `Changes` ↔ `Code` transitions with lightweight gutter markers and live manual-edit awareness (no inline diff overlay in `Code`, no Change Group provenance tags, no `Verify` latch).

### Future Explorations (Defer Until v1 Feels Great)
- **Evidence-based cross-Task context sharing** (e.g., pull-based `task_read`/`task_search` tools over SQLite/FTS5, explicit `@` task references, or Seed Packets / topology-matched task injection—built only after empirical usage traces show where per-Task isolation falls short).
- **Change Group provenance tags & `Verify` latches** (attaching Task provenance and fold-on-verify latches once reliable hunk-level attribution exists across multi-agent and manual edits).
- **Tucked margin markers & richer Task lifecycle** (folding Pinned Tasks to quiet `◎` margin markers or adding other `active`/`tucked` lifecycle states once real usage shows multiple open plates need it).
- **Targeting & quoting inside Tasks** (highlighting text inside an AI Task to quote-reply in that Task's session or fork a branched Task, and targeting task cards in Aim Mode).
- **Concurrent read-only forks** (spawning parallel side-queries from a cached Task session prefix without blocking an in-flight turn).
- **Agent-placed secondary tasks (`flag_seam`)** allowing the agent to drop signal-red warning pins onto unanchored files or symbols it notices during a run.
- **Multi-pin chaining (`Shift + Click` → `① ② ③`)** to tie multiple cross-file coordinates into a single relational Task.
- **Annotated screenshot markup** (drawing boxes/callouts directly on captured desktop/web UI renders).
- **Push-to-talk voice + cursor targeting** (*speaking while pointing* to bypass typing entirely).

---

## 9. Topo Code Verification Checklist

Alongside the general checklist in [`UI_DESIGN.md`](./UI_DESIGN.md), verify every Topo Code screen or component against:

1. **Direct floating Task flow:** Can users target `Changes` or `Code` directly and receive 1-level-deep floating follow-ups over content (at most one open plate at a time, without reflowing code/diffs or teleporting to a separate chat), while the Tasks panel stays immediately accessible and synced in the right panel?
2. **Omnidirectional orientation:** Can users jump cleanly between Tasks, Change Groups, and hand-editable Code—and spring back via the bottom Trail without losing their place?
3. **Collision-free engineering layers:** Is there clean material and color separation between floating Tasks, enamel UI signals, syntax highlighting, calm diff washes, and LSP diagnostics?
4. **Two-panel laptop discipline & clutter control:** Does the two-panel layout preserve generous room for code and diffs on 13–16" screens, and do Pinned Tasks stay single-open and lift wholesale via the `Tasks` toggle?
