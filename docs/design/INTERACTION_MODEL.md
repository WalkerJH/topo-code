# Interaction Model

> **Related docs:**
> - **[UI Design Direction](./UI_DESIGN.md)** — Visual language, materials, color system, typography, and general UX principles (*Optical Functionalism*).
> - **[Guiding Principles](../PRINCIPLES.md)** — Project north stars for evaluating changes.
> - **[Roadmap](../ROADMAP.md)** — Upcoming work and deferred interaction explorations.

This guide describes how Topo Code's workspace, targeting gestures, AI Tasks, and navigation fit together. Use it as a contributor reference when designing or modifying user-facing workflows.

---

## 1. Core Mental Model

AI coding agents read, reason, and emit linear text. Engineers think spatially—understanding code structure visually at a glance and moving far faster than they type.

Most AI coding tools force the human into the agent's 1D chat habitat: describing what is on screen in prose, waiting for edits, then switching back to code or flat diffs to verify the result. Topo Code flips this by organizing the workspace into **two synchronized layers** inside a **two-panel workbench**:

- **The Instrumentation Layer (`Changes`, `Code`):** Live editable code, structural Change Groups, and semantic signals. Interactive controls feel like calibrated instruments, while static structure borrows cartographic clarity.
- **The Task Layer (AI Interaction & Marginalia):** A shared task and annotation layer floating cleanly over the work. You anchor concise **Tasks** directly to the code or diffs in front of you—or run parallel discussions in the **Tasks** panel—while the agent follows up in place.

> **Plainspoken labels over costume:** Optics and cartography guide the *feel* and spatial clarity, not the copy. Use words engineers immediately understand (`Changes`, `Code`, `Tasks`, `Scale`) and ensure every visual cue encodes real data.

### Emotional North Stars

Every workflow in Topo Code should communicate three feelings:

1. **Calm at AI speed:** Even when an agent works rapidly across many files, the workspace stays spatially stable, structured, and under your control.
2. **Genuine understanding:** You can see *what* changed, *why* it changed, and *what it affects*—making it easy to extend, debug, or edit by hand with confidence.
3. **Flow state:** Moving between reviewing, editing, prompting, and following links feels fast, direct, and effortless.

---

## 2. Two Starting Points, One Loop

Engineers typically start a task either from code they are reading or from behavior they observe outside the editor. Topo Code supports both entry points cleanly:

1. **Code & Structural Review** *(shared context with the agent)*
   Anchor directly to symbols, lines, diff hunks, Change Groups, or your own uncommitted manual edits (e.g., *"propagate this pattern to callers"*).
2. **External Output & Runtime Evidence** *(context only the human sees)*
   Paste logs, stack traces, or UI captures into the **Tasks** panel so the agent can locate and explain the root cause on the relevant code before making edits.

---

## 3. The Two-Panel Workbench & Tasks

Real engineering happens on 13–16" laptops as well as wide monitors. Topo Code uses a disciplined **two-panel layout**—two framed matte plates separated by a recessed workbench gutter—to protect horizontal space for code and diffs:

- **Left panel (`Tasks`):** Always accessible, resizable from a slim strip to wider discussion widths, sitting slightly quieter in contrast until focused. Its top cap holds app-level context (repo picker, icon-only theme toggle, settings) in one compact cluster.
- **Right panel (`Changes` / `Files`):** Switches cleanly via its own scoped top-bar toggle between structured change review and hand-editable files, sharing a locked sidebar width, header horizon, and achromatic selection grammar across both surfaces. It commands visual calm and prominence.

### Pinned Tasks vs. Non-Pinned Tasks

Every Task is an independent, self-contained conversation with **one clear home**, preventing panels from competing over the same thread:

- **Pinned Tasks (live on the main canvas):** Created from `Changes` or `Code` via text selection, `Ctrl/⌘ + .`, or a structural header `Task` button. They float as elevated, single-level plates over code and diffs—anchored to the target line, hunk, symbol, or Change Group—without reflowing text or disturbing scroll position.
  - **One open plate at a time:** Opening or focusing a Pinned Task closes any other open plate, keeping code readable and preventing overlapping clutter.
  - **Self-contained in place:** Each plate supports inline replies, a compact scrollable thread with an expand/collapse toggle for longer conversations, and a collapsible tool-activity disclosure (`▸ 5 tool calls · 6.2s`).
  - **Edits land on the canvas:** Agent edits update `Changes` and `Code` directly, while the floating Task remains anchored as rationale and receipt.
- **Non-Pinned Tasks (live in the `Tasks` panel):** Created directly in the left `Tasks` panel for open-ended planning, architectural discussion, or pasting external logs and stack traces.

### The `Tasks` Panel

The `Tasks` panel is scoped to the current repository and uses an **`Open | Resolved`** sub-tab switch in its header:

- **`Open` view (default):**
  - **Active Tasks list (top):** Lists all running and unresolved Tasks (both Pinned and Non-Pinned) with live status indicators, concise titles, and a **`New Task`** button.
    - Clicking a **Pinned Task** navigates the main panel to its anchor (recording your previous spot in the **Trail**) and opens its floating plate in place. If a Pinned Task's anchor or file no longer exists, it falls back cleanly to a read-only transcript in the `Tasks` panel.
    - Clicking a **Non-Pinned Task** displays it in the lower area without moving the main panel.
  - **Task detail / composer (bottom):** Shows the selected Non-Pinned Task's header, `Done ✓` resolve latch, conversation timeline, and reply composer—or a fresh composer (`model`, `effort`, `Send`) when starting a new Task.
- **`Resolved` view:**
  - Lists completed Tasks sorted by recency.
  - Each item can be **Unresolved** (returned to `Open`) or **Deleted** (with confirmation).
  - Clicking a resolved item toggles a read-only transcript preview in the lower area.

### Clutter Control

To keep the workspace readable over long sessions:

1. **Single-open plates:** At most one floating Pinned Task plate is open on the canvas at any time.
2. **Resolved latch (`Done ✓`):** Clears completed Tasks from the live canvas and moves them to the `Resolved` view.
3. **Master `Tasks` toggle:** A single switch in the top bar lifts or restores the entire Task layer off the canvas instantly.

---

## 4. Global Targeting Gestures

AI interaction should feel ambient and universal across `Changes` and `Code`—closer to an editor's code actions or a design tool's comment pin than a right-click menu.

### Universal Text Selection
- Highlight any text in `Changes` or `Code` (code spans or diff lines).
- A quiet **`⌖ Task`** trigger appears in the selected line's left margin (over the line-number gutter so it never obscures code).
- **`Ctrl/⌘ + .`** triggers the same flow anywhere, anchoring to the current selection or cursor position.

### Structural Header Triggers (`Changes`)
- Hovering (or focusing) a **Change Group**, **Symbol card**, or **File diff** header reveals a quiet **`Task`** action on the right side of the header.
- Clicking it anchors a Pinned Task directly to that group, symbol, or file in one click without selecting text or entering a separate mode.

### The Command Aperture (`Target → Steer`)
Triggering selection, `Ctrl/⌘ + .`, or a header `Task` button opens a compact floating input snapped near the target:
- **Inline scope switcher:** When multiple structural scopes apply (e.g., `Selection` / `Line` → enclosing `Symbol` → `Change Group`), a compact scope toggle lets you widen or narrow the anchor before sending.
- **Attached anchor pills** show the exact structural context already included, turning paragraph-long prompts into brief directives.
- **Unified agent capability:** Tasks run with a single unified mode and full tool access, so the user does not have to choose upfront between asking a question and requesting edits.

---

## 5. Agent Feedback & Session Boundaries

### One Task, One Independent Session
- Each Task owns its own conversation history, anchor (if pinned), resolved state, and Scope Receipt.
- Follow-ups, pushback, and iteration continue inside the same Task.
- New Tasks start cleanly from their anchor and live repository state, keeping parallel Tasks independent and free of cross-task bleed.

### Calm Runtime Feedback
Runtime activity routes predictably to the right surface:

- **What changed** updates the **Instrumentation Layer** (`Changes` and `Code`).
- **Reasoning, tool activity, and prose** render in the **Task** (floating plate for Pinned Tasks; `Tasks` panel for Non-Pinned Tasks).
- **In-flight:** Tasks display a compact, tabular status line (`reading wal.rs · 4 tools · 6.2s`, `Cancel`) mirrored in the `Open` list. Rapid edit bursts settle smoothly without jarring redraws, and the agent **never** switches views or hijacks scroll.
- **Settled receipts:** Concise answers include clickable `path:line` jump chips (`→ wal.rs:88`) for navigating to distant code, and multi-file edits attach a deterministic **Scope Receipt** (`Edited 3 files · +42 −11`) summarizing observed edits.
- **Errors & blocked states:** Failed or blocked turns surface unmistakably in signal red on the Task and in the `Open` list. File-level edit conflicts belong to the `Code` editor rather than being duplicated inside Tasks.

---

## 6. Omnidirectional Linking & Spatial Continuity

Users should be able to move freely between **Tasks**, **Changes**, and **Code** without losing their bearings:

- **Shared Coordinate Sync:** Focusing a symbol, hunk, or Change Group quietly orients connected views around the same coordinate.
- **Task-to-Code Linking:** Tasks jump directly to Change Groups and code spans via `path:line` jump chips and anchors.
- **`Changes` ↔ `Code` Continuity:** Switching between structured diff review and hand-editing preserves focus on the exact symbol or line, with lightweight changed-line gutter markers and live awareness of uncommitted manual edits.
- **Non-Destructive Exploration Trail:** Multi-hop jumps (`Task → Group 01 → solver.rs:44 → wal.rs:88`) record in a quiet, right-aligned bottom **Trail** alongside background telemetry so you can explore deeply and spring back with **`Alt + ←`**.

---

## 7. Applying `UI_DESIGN.md` to Topo Code

Topo Code maps the app-agnostic visual system in [`UI_DESIGN.md`](./UI_DESIGN.md) to its engineering surfaces as follows:

- **Enamel Accent Mapping:**
  - **Signal Red:** High-attention signals—active reticle triggers, failed/errored turns, warnings/errors, and destructive actions.
  - **Cyanotype / Survey Blue:** Data flow, callers/callees, cross-surface links, and `path:line` jump chips.
  - **Optical Viridian:** The Task layer, header `Task` triggers, anchored answers, and structural contours.
- **Coexisting with Syntax Highlighting, Diffs & Diagnostics:**
  - Differentiate floating **Tasks** primarily by **material, elevation, and geometry** (matte plate surface, crisp rim, header bar) rather than relying on viridian hue alone to separate them from diff additions.
  - Keep **diff additions and deletions** calm and low-saturation with crisp gutter hairlines so review hunks, diagnostics, and floating Tasks remain distinct at a glance.
- **Typographic Registers & Telemetry:**
  - Visually separate *code and diffs*, *structural chrome* (engraved labels and calibrated units like `LN 42`, `3 CALLERS`), and *Task prose* (clean sans typography with inline code chips and jump links).
- **Progressive Disclosure & Continuous Depth:**
  - Keep default surfaces uncluttered, revealing deeper diagnostics, filters, cosmetic folds, and raw tool traces on demand.

### Topo Code Anti-Patterns

In addition to the general anti-patterns in [`UI_DESIGN.md`](./UI_DESIGN.md):

- **No "Two Separate Labs" round-tripping:** Never force users to leave code or diffs to describe their screen in a disconnected chat sidebar, or teleport inline actions away from the user's focus.
- **No bolted-on right-click AI menus:** AI interaction should be ambient and consistent across `Changes` and `Code`, not buried in context menus.
- **No corkboard clutter:** Floating Pinned Tasks must stay single-level, show at most one open plate at a time, and clear cleanly when resolved or toggled off.

---

## 8. Contributor Verification Checklist

Alongside the general checklist in [`UI_DESIGN.md`](./UI_DESIGN.md#8-implementation-checklist), verify Topo Code workflows against:

1. **Direct floating Task flow:** Can users target `Changes` or `Files` directly and follow up in single-level floating plates (one open at a time, without reflowing code or hijacking scroll) while the `Tasks` panel stays synced on the left?
2. **Omnidirectional orientation:** Can users jump cleanly between Tasks, Change Groups, and hand-editable Code—and spring back via the bottom Trail without losing their place?
3. **Collision-free layers:** Is there clear material and color separation between floating Tasks, enamel UI signals, syntax highlighting, calm diff washes, and diagnostics?
4. **Laptop viewport discipline & clutter control:** Does the two-panel layout preserve generous horizontal room on 13–16" screens, and do Pinned Tasks stay single-open and lift wholesale via the `Tasks` toggle?
