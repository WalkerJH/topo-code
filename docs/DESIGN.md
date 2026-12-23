# Design Guide — Optical Functionalism

This document is the source of truth for **Topo Code's** design philosophy, UX opinions, interaction model, and visual language. It is meant to be both **actionable** for building Topo Code features and **portable** as a blueprint for sibling tools.

---

## 1. Design Philosophy & Influences: Optical Functionalism

**Optical Functionalism** draws from two human-scale craft traditions to make complex, high-velocity technical software feel clear, tactile, and calm:

- **Precision Optics & Calibrated Instruments:** Interactive controls draw from scientific and mechanical equipment—Zeiss microscopes, mechanical Leica and Nikon cameras, Mitutoyo calipers, and drafting instruments—evoking crisp physicality, tactile detents, and honest affordances.
- **Swiss Cartography:** Static structure and spatial orientation draw from Swisstopo maps, survey grids, and scale bars—turning dense terrain into legible, self-explaining hierarchy.

### Metaphors as Guidance, Not Costume

Treat precision optics and cartography as **behavioral and visual north stars**, not literal copy rules or decorative themes:

- **Plainspoken labels over thematic jargon:** Use words engineers immediately understand (`Changes`, `Code`, `Tasks`, `Scale`) rather than hardware or cartography cosplay.
- **Every visual cue carries real signal:** Avoid decorative motifs—such as arbitrary coordinates, compass bearings, or contour lines—that do not encode real data.
- **Room to invent:** Define material feel, spatial principles, and interaction grammar rather than rigid screen templates.

### Emotional North Stars

1. **Calm at high speed:** Even when agents or background jobs work rapidly across files, the workspace stays spatially stable, structured, and under user control.
2. **Genuine understanding:** Structure, state, and cause-and-effect remain immediately legible—showing *what* changed, *why*, and *what it affects* so users can verify, debug, or intervene with confidence.
3. **Flow state:** Moving between reviewing, inspecting, prompting, editing, and following links feels fast, direct, and effortless.

### Core Design Qualities

- **Tactile Precision:** Human-scale controls with honest physical affordances—recessed tracks, detented switches, crisp rims, and subtle top-edge light catches—without heavy skeuomorphism.
- **Optical Clarity:** High contrast where it counts, well-lit matte surfaces, disciplined signal-to-noise ratio, and low visual fatigue over long sessions.
- **Spatial Continuity:** Hierarchy, scale, and synchronized orientation that keep users oriented across views.
- **Welcoming Rigor:** Plainspoken copy, self-explaining indicators, and progressive disclosure that orient newcomers quickly while letting experts move at keyboard speed.

| Craft Inspiration | UI Translation |
| :--- | :--- |
| **Microscope detents & aperture rings** | Recessed tracks with raised, detented mode/scale stops and physical press feedback |
| **Mechanical camera flag indicators** | Solid, flat painted-enamel indicator flags on engaged toggles and latches (never glowing neon LEDs) |
| **Instruments & drafting sheets on a workbench** | Distinct matte plates with crisp machined hairlines, clear elevation hierarchy, and clean structural separation |
| **Viewfinder & survey perimeter** | Unobstructed primary canvas with quiet tabular telemetry and navigation trails pinned to the edges |
| **Cartographic keys & drafting marginalia** | Engraved uppercase micro-labels, scale cues, and elevated, material-distinct annotation layers |

---

## 2. Core UX Opinions & Interaction Model

### Spatial Workspaces over 1D Chat Habitats

AI agents and automated pipelines emit linear text streams, while engineers think spatially and visually. Most AI tools force humans into a 1D chat habitat: describing on-screen context in prose, waiting for output, then switching back to code or flat diffs to verify. Topo Code flips this with **two synchronized layers**:

- **The Instrumentation Layer (Primary Domain Canvas):** Live, structured domain artifacts with direct manipulation. In Topo Code, this is `Changes` (structural Change Groups and semantic signals) and `Code` (live editable files); in a sibling CI app, pipeline graphs, build stages, and structured logs.
- **The Task Layer (AI Interaction & Marginalia):** A collaboration and annotation layer floating cleanly over the work or alongside it. Users anchor concise **Tasks** directly to artifacts—or run parallel discussions in the **Tasks** panel—while agents follow up in place.

### Two Starting Points, One Loop

1. **In-Place Structural Review *(context on the canvas)*:** Anchor directly to symbols, lines, diff hunks, Change Groups, or manual edits (e.g., *"propagate this pattern to callers"*).
2. **External Evidence & Open-Ended Goals *(context outside the canvas)*:** Paste logs, stack traces, UI captures, or high-level prompts into the **Tasks** panel so the agent can locate and explain the relevant canvas artifacts before acting.

### The Two-Panel Workbench & Viewport Discipline

To protect horizontal space on 13–16" laptops as well as wide monitors, Topo Code uses a **two-panel layout**—two framed matte plates separated by a recessed workbench gutter:

- **Primary Canvas (Right — `Changes` / `Files`):** Commands visual calm and prominence. Switches via a scoped top-bar toggle between structured review and direct editing while sharing sidebar proportions, header alignment, and selection grammar.
- **Auxiliary Panel (Left — `Tasks`):** Resizable from a compact strip to wider discussion widths, sitting slightly quieter in contrast until focused. App-level controls (workspace/repo selector, theme toggle, settings) live compactly in its top cap rather than a full-width header.

### Pinned vs. Unpinned Tasks & Clutter Control

Every Task is an independent conversation with **one clear home**:

- **Pinned Tasks (on the primary canvas):** Anchored to a line, span, symbol, or Change Group as elevated, single-level matte plates that never reflow underlying text or disturb scroll position.
  - **One open plate at a time:** Opening or focusing a Pinned Task closes any other open plate, preventing overlapping corkboard clutter.
  - **Self-contained in place:** Supports inline follow-ups, compact scrollable threads (with expand/collapse), and collapsible tool-activity summaries. Agent edits land directly on the canvas while the Task remains anchored as rationale and receipt.
- **Unpinned Tasks (in the `Tasks` panel):** Created in the left panel for open-ended planning, cross-cutting questions, or pasting external logs.
- **Active vs. Resolved lifecycle:** The `Tasks` panel tracks all open work—clicking a Pinned Task jumps the canvas to its anchor (recording the jump in the navigation trail); clicking an Unpinned Task opens it in the panel. Resolving a Task moves it to a `Resolved` archive (where it can be previewed, reopened, or deleted). If a Pinned Task's anchor disappears, it falls back cleanly to a read-only transcript in the `Tasks` panel.
- **Wholesale layer toggle:** A top-bar `Tasks` switch hides or restores the entire floating Task layer on the canvas for uninterrupted focus.

### Ambient Targeting & The Command Aperture (`Target → Steer`)

AI triggers should feel ambient and universal—closer to editor code actions or design comment pins than buried right-click menus:

- **Selection & Keyboard Triggers:** Selecting text or pressing `Ctrl/⌘ + .` reveals a quiet `Task` trigger in the margin without obscuring content.
- **Structural Header Triggers:** Hovering a structural unit (Change Group, Symbol card, File header) reveals a quiet `Task` action that anchors to the whole unit in one click.
- **Scoped Command Aperture:** Triggering a Task opens a compact floating input near the target with context pills and an inline scope switcher (e.g., `Selection` ↔ `Symbol` ↔ `Change Group`). Attached structural context keeps prompts brief, and unified agent capabilities mean never choosing upfront between asking a question and requesting edits.

### Independent Sessions & Calm Runtime Feedback

- **One Task, One Session:** Each Task owns its history, anchor, and state; parallel Tasks run without context bleed.
- **Predictable Routing:** Domain changes update the **Instrumentation Layer** directly; reasoning, tool activity, and prose stay inside the **Task**.
- **Calm In-Flight Behavior:** Running Tasks show a compact tabular status readout with a clear cancel action. Rapid updates settle without layout shifts, and background activity **never** switches the active view or hijacks scroll.
- **Deterministic Receipts & Honest Errors:** Completed responses include clickable reference chips (`path:line`) and a concise **Scope Receipt** summarizing modifications. Failed or blocked states surface in signal red on the Task and task list, while file-level edit conflicts surface on the primary canvas (`Code`) rather than duplicating inside Tasks.

### Omnidirectional Linking & Non-Destructive Navigation

- **Shared Coordinate Sync:** Focusing a symbol, hunk, or group quietly orients connected views to the same coordinate.
- **Seamless Review ↔ Edit Transitions:** Switching between `Changes` and `Files` preserves focus on the exact symbol or line, with changed-line gutter markers and live awareness of uncommitted manual edits.
- **Exploration Trail:** Multi-hop jumps across tasks, groups, and files record in a quiet bottom **Trail** alongside background telemetry so users can spring back (`Alt + ←`) without losing their place.

### Welcoming Rigor & Progressive Disclosure

- **Quiet defaults:** Keep primary toolbars and canvases uncluttered; reveal deeper diagnostics, secondary filters, cosmetic folds, and raw tool traces on demand via tactile toggles and expandable strips.
- **Continuous depth:** Support newcomers and experts in one instrument—from structural summaries down to fine-grained inspection, direct editing, and live telemetry.
- **Subtle keyboard fluency:** Pair plainspoken labels with quiet inline key hints.

---

## 3. Visual Language: Matte Hardware & Painted Enamel

### Sibling Polarities: Dark Mode & Light Mode

Treat **Dark Mode** and **Light Mode** as first-class sibling environments with distinct material metaphors—never a naive color inversion:

- **Dark Mode — *Instruments & Maps on a Matte Carbon Workbench*:** Awake, crisp, and well-lit—like instruments and drafting sheets on a matte black workbench under a studio lamp, not a dim night theme. Built on true **neutral matte carbon and obsidian** (no cool blue-slate SaaS tones or olive-brown military grays).
- **Light Mode — *Satin Aluminum & Crisp Paper Drafting Table*:** Modeled on a sunlit Swiss cartographic studio: true-neutral light gray tables, crisp archival off-white plates, anodized aluminum strips, and satin-aluminum detented controls with crisp dark rims.

### Three-Level Physical Surface Grammar

Organize depth across three physical planes with tight, machined geometry (`1px` rims and `2px–4px` corner radii):

1. **Recessed Tracks & Wells:** Darker inset wells with crisp inner shadows for mode rails, filter bars, search inputs, code/log recesses, and tabular readouts.
2. **Resting Plates:** Grounded workbench panels and floating overlay cards with a machined rim and subtle top-edge light catch.
3. **Raised Detents & Controls:** The brightest/highest neutral surface with a subtle vertical sheen, stronger rim, and physical press feedback when engaged.

| Surface / Ink Role | Dark Mode *(Matte Carbon Workbench)* | Light Mode *(Drafting Table)* |
| :--- | :--- | :--- |
| **Table / Canvas Base** | Deep neutral matte carbon | True-neutral light gray drafting table |
| **Recesses / Tracks** | Darker inset wells and code recesses | Slightly shaded inset wells and tracks |
| **Resting Plates** | Grounded matte charcoal plates | Crisp archival paper / off-white matte plates |
| **Housings / Chrome Strips** | Neutral anodized aluminum bands | Soft neutral satin-aluminum bands |
| **Raised Detented Controls** | Highest neutral surface with crisp top-edge sheen | Brightest matte face with subtle gradient and crisp rim |
| **Primary Ink** | Crisp optical white (without harsh bloom) | Deep slate-carbon ink (avoiding pure-black heaviness) |
| **Secondary Ink** | Bright anodized silver | Strong graphite charcoal |
| **Tertiary / Chrome Ink** | High-legibility neutral slate | Firm muted graphite |
| **Disabled Ink** | Dedicated subdued slate (no ad-hoc opacity dimming) | Dedicated subdued warm-neutral gray |

### The 90/10 Rule & Flat Enamel Accents

Keep ~90% of UI chrome achromatic—including ordinary selection and focus states, which rely on surface elevation, crisp rims, and high-contrast ink. Reserve saturated color strictly for **flat painted-enamel** state and semantic meaning (**zero glowing neon `box-shadow`s**):

| Enamel Accent | General Semantic Role | Topo Code Application |
| :--- | :--- | :--- |
| **Leica Carmine / Swiss Signal Red** | High-attention alerts, active targeting triggers, errors/failures, conflicts, and destructive actions *(never ordinary selection)* | Active reticle triggers, failed/blocked agent turns, diagnostics errors, and destructive actions |
| **Cyanotype / Survey Blue** | Structural flow, directional relationships, cross-surface links, and jump targets | Data flow, callers/callees, cross-surface references, and `path:line` jump chips |
| **Optical Viridian** | Lens-coating / drafting-ink green for the annotation/task layer, verified states, and structural contours | The Task layer, header `Task` triggers, anchored responses, and structural contours |

### Signal Separation, Semantic Tokens & Spatial Cues

- **Differentiate overlays by material and elevation:** Over rich canvas colors (syntax highlighting, diff washes, charts), separate floating Tasks and popovers through **material, elevation, and geometry** (solid matte plate, crisp rim, distinct header bar) rather than accent hue alone.
- **Calm content washes & balanced syntax:** Keep inline content tints (diff additions/deletions) low-saturation with crisp gutter hairlines so domain content, diagnostics, and enamel signals never collide. Balance syntax pigments for equal legibility on plain recesses and tinted diff washes.
- **Shared semantic token grammar:** Define surfaces, rims, inks, enamel accents, and content washes through semantic roles calibrated per polarity so Dark and Light modes share identical component structure.
- **Data-backed cartographic cues:** Use registration marks, focus brackets, scale rules, and calibrated units wherever they genuinely aid orientation or encode real structure.

---

## 4. Typography & Information Hierarchy

- **Strict Technical Pairing (No Serifs or Cursive):**
  - **UI & Conversational Prose:** Utilitarian neo-grotesque sans (*IBM Plex Sans*).
  - **Code, Data, Labels & Telemetry:** High-legibility monospace (*Intel One Mono*).
  - Never use decorative serifs, italic literary headers, or cursive fonts.
- **Three Typographic Registers:**
  1. *Primary domain content:* Monospace code, diffs, and structured logs in primary ink.
  2. *Structural chrome:* Engraved uppercase monospace micro-labels with wide tracking for panel headers, section dividers, and calibrated units (`LN 42`, `3 CALLERS`).
  3. *Task & annotation prose:* Clean sans-serif body copy with inline code pills and clickable jump chips.
- **Four-Step Type Scale:** Constrain sizes to four functional tiers: compact micro-labels/badges/telemetry, standard UI controls/code/body copy, multi-line inputs/empty states/prominent prose, and section/dialog headings.
- **High Contrast Floor:** Exceed standard SaaS contrast minimums. Keep default prose, code identifiers, and unchanged diff lines in primary ink; give syntax operators at least secondary-ink contrast; keep small uppercase labels legible in both polarities; and never stack low opacity onto muted text tokens.
- **Tabular Numerals Everywhere:** Apply tabular numerals across all line numbers, counts, timings, diff stats, and live metrics so columns align and counters never jitter.

---

## 5. Balance, Anti-Patterns & Verification Checklist

### Creative Tensions to Balance

- **Physical yet modern:** Crisp mechanical depth and detents without heavy skeuomorphism.
- **Metaphor-informed yet plainspoken:** Optical and cartographic feel without thematic jargon in UI copy.
- **Awake yet calm:** High contrast and distinct surface separation so dark mode feels like a well-lit workbench, not a dim lullaby.
- **Capable yet uncluttered:** Secondary tools and floating layers reachable everywhere, yet shallow and easy to tuck away.

### Explicit Anti-Patterns

- **No "Two Separate Labs" round-tripping:** Never force users off the canvas to describe on-screen context in a disconnected chat box, or teleport inline actions away from focus.
- **No bolted-on right-click menus for core flows:** Primary AI and inspection actions must feel ambient and consistent across surfaces.
- **No corkboard clutter:** Floating plates stay single-level, allow at most one open plate on the canvas at a time, and clear cleanly when resolved or toggled off.
- **No literal costume or decorative noise:** Avoid thematic jargon where plain words are clearer, and skip decorative cartographic motifs that encode no data.
- **No alien minimalism or hidden affordances:** Avoid sterile facades that strip away structural boundaries or physical control cues.
- **No military field tech:** Avoid olive-brown gunmetal grays, tactical amber palettes, and glowing LED indicator bars.
- **No generic web or corporate SaaS clichés:** Avoid cool blue-slate dark themes, italic serif headers, left-bordered callout boxes, glowing green status dots, and bolted-on prompt bars.

### Design & Contributor Checklist

1. **Tactile & non-literal fit:** Do controls feel like human-scale hardware and static structures read with cartographic clarity—while keeping copy plainspoken and visual cues data-backed?
2. **Direct, non-disruptive Task flow:** Can users target artifacts in place and follow up in a single-level floating plate (one open at a time, no content reflow or scroll hijacking) while the `Tasks` panel stays synced?
3. **Omnidirectional orientation:** Can users move seamlessly between Tasks, `Changes`, and `Files`—and spring back via the navigation trail without losing their place?
4. **Collision-free layers & flat color:** Are all enamel accents flat (no neon glow), with clear material, elevation, and color separation between UI signals, floating plates, syntax highlighting, and diff washes?
5. **Material honesty & viewport discipline:** Does Dark Mode feel like neutral matte carbon and Light Mode like archival paper and satin aluminum, with the two-panel layout preserving horizontal space on 13–16" laptops?
6. **Legibility & welcoming rigor:** Do labels maintain high contrast, use tabular numerals for live telemetry, and orient newcomers quickly while rewarding keyboard fluency?
