# UI Design Direction — Optical Functionalism

> A portable design reference covering **visual design**, **interaction design**, and **general UX guidance**. Its principles, materials, color system, typography, and interaction grammar are app-agnostic and can be applied to any focused software workspace or tool.
>
> For how this design system maps onto Topo Code's specific surfaces and Task workflows, see **[Interaction Model](./INTERACTION_MODEL.md)**.

### Quick Navigation
1. [Identity & Philosophy](#1-identity--philosophy-optical-functionalism)
2. [Core Design Qualities](#2-core-design-qualities)
3. [Interaction Design & General UX Direction](#3-interaction-design--general-ux-direction)
4. [Color & Surface System](#4-color--surface-system-matte-hardware--painted-enamel)
5. [Geometry, Layout & Spatial Rhythm](#5-geometry-layout--spatial-rhythm)
6. [Typography & Information Hierarchy](#6-typography--information-hierarchy)
7. [Balance, Calibration & Anti-Patterns](#7-balance-calibration--anti-patterns)
8. [Implementation Checklist](#8-implementation-checklist)

---

## 1. Identity & Philosophy: Optical Functionalism

**Optical Functionalism** draws from two grounded, human-scale craft traditions to make complex, information-dense software feel clear, tactile, and calm:

- **Precision Optics & Calibrated Instruments:** Interactive controls draw from scientific and artistic equipment—Zeiss microscopes, mechanical Leica/Nikon cameras, Mitutoyo calipers, and drafting instruments—evoking crisp, satisfying physicality, tactile detents, and honest affordances.
- **Swiss Cartography:** Static structure and spatial orientation draw from Swisstopo maps, survey grids, and scale bars—disciplines that turn vast, complex terrain into legible, self-explaining hierarchy.

### Metaphors as Guidance, Not Costume

Treat precision optics and cartography as **behavioral and visual north stars**, not literal copy rules or rigid layout constraints:

- **Prefer plainspoken labels over thematic jargon.** Use words users immediately understand rather than literal hardware or cartography cosplay.
- **Every visual cue should carry real signal.** Avoid decorative motifs—such as arbitrary coordinates, compass bearings, or contour lines that do not encode real data. Keep the craft discipline; skip the costume.
- **Leave room to invent.** This document defines the material feel, spatial principles, and interaction grammar—not fixed screen layouts or prescribed widget inventories.

### Core Emotional Truths

Every workflow built with this design language should communicate three feelings:

1. **Calm at high speed:** Even during rapid updates, parallel activity, or complex multi-step work, the workspace stays spatially stable, structured, and under the user's control.
2. **Genuine understanding:** Structure, state, and cause-and-effect remain immediately legible—empowering users to inspect, verify, and act directly with confidence.
3. **Flow state:** Moving between thinking, inspecting, editing, and navigating feels fast, kinetic, and genuinely satisfying.

---

## 2. Core Design Qualities

Build every surface and control toward four qualities:

- **Tactile Precision:** Human-scale controls with honest physical affordances—recessed tracks, detented switches, crisp rims, and subtle top-edge light catches—without falling into heavy skeuomorphism.
- **Optical Clarity:** High contrast where it counts, well-lit matte surfaces, disciplined signal-to-noise ratio, and low visual fatigue over long sessions.
- **Spatial Continuity:** Honest structure organized through hierarchy, scale, and synchronized orientation so users never lose their bearings when moving between views.
- **Welcoming Rigor:** Plainspoken copy, self-explaining indicators, and progressive disclosure that orient newcomers quickly while letting experts move at keyboard speed.

### Craft-to-UI Pattern Translation

| Craft Inspiration | UI Implementation Pattern |
| :--- | :--- |
| **Microscope detents & aperture rings** | Recessed tracks with raised, detented mode/scale/depth stops and physical `:active` press feedback |
| **Mechanical camera flag indicators** | Solid, flat painted-enamel indicator flags on engaged toggles and confirmed latches (never glowing neon LEDs) |
| **Instruments & drafting sheets on a workbench** | Distinct matte plates with crisp machined hairlines, clear elevation hierarchy, and clean structural separation |
| **Viewfinder & survey perimeter** | Unobstructed primary canvas for core content, with quiet tabular telemetry and navigation trails pinned cleanly to the edges |
| **Cartographic keys & drafting marginalia** | Engraved uppercase micro-labels, graphic scale cues, and elevated, material-distinct annotation or overlay layers |

---

## 3. Interaction Design & General UX Direction

Apply Optical Functionalism to behavior as well as appearance:

- **Direct, in-place action:** Let users act directly on the content in front of them—where attention already lives—rather than forcing round-trips to disconnected panels or hiding primary workflows behind context menus.
- **Non-disruptive floating layers:** Overlays, popovers, and inline annotations should float cleanly above the primary canvas with clear elevation and shallow hierarchy (avoiding nested-overlay clutter) without reflowing underlying content, hijacking scroll, or unexpectedly switching views.
- **Reversible clutter control:** Give secondary layers and floating overlays a clean visual lifecycle—active when needed, tucked to quiet indicators when resting, and dismissible or toggleable wholesale when uninterrupted focus is required.
- **Spatial continuity & non-destructive navigation:** Orient connected views around the user's active focus, preserve provenance across jumps, and maintain a lightweight navigation trail so users can investigate deeply and spring back without losing their place.
- **Calm runtime feedback & honest states:** Keep in-flight status quiet, compact, and tabular; debounce jarring layout recalculations during rapid bursts of updates; surface errors, conflicts, and blocked states unmistakably in context so they can be resolved immediately.
- **Welcoming rigor & progressive disclosure:**
  - *Quiet defaults:* Keep primary toolbars and canvases clean and focused. Surface deeper diagnostics, secondary filters, and raw telemetry on demand through tactile toggles and expandable strips.
  - *Continuous depth in one instrument:* Support newcomers and power users in the same interface—from high-level summaries down to fine-grained inspection, direct editing, and detailed telemetry.
  - *Plainspoken copy & subtle keyboard fluency:* Favor clear labels, explicit units, and quiet inline key hints (`⌘K`, `[ ]`) so keyboard speed develops naturally over time.

---

## 4. Color & Surface System: Matte Hardware & Painted Enamel

Treat **Dark Mode** and **Light Mode** as first-class sibling environments with distinct material metaphors—never a naive color inversion.

- **Dark Mode — *Instruments & Maps on a Matte Carbon Workbench*:** Awake, crisp, and well-lit—like precision instruments and drafting sheets laid on a matte black workbench under a clean studio lamp, not a sleepy, low-contrast night theme. Use true **neutral matte carbon and obsidian**.
  - Avoid **cool blue-slate** (reads as corporate SaaS boilerplate).
  - Avoid **olive-brown warm grays** (reads as military/tactical field tech).
- **Light Mode — *Satin Aluminum & Crisp Paper Drafting Table*:** Modeled on a sunlit Swiss cartographic drafting studio, combining true-neutral light gray tables, crisp matte archival plates, anodized chrome strips, and satin-aluminum detented controls with crisp dark rims.

### Surface & Ink Roles

Exact hex values live in `packages/ui/src/tokens.css` as the single source of truth. Calibrate each role independently per polarity so both themes hit high instrument-dial legibility without harsh extremes:

| Role | Dark Mode *(Matte Carbon Workbench)* | Light Mode *(Drafting Table)* |
| :--- | :--- | :--- |
| **Table / Canvas Base** | Deep neutral matte carbon | True-neutral light gray drafting table |
| **Recesses / Tracks** | Slightly darker inset wells and code recesses | Slightly shaded inset wells and tracks |
| **Resting Plates** | Grounded matte charcoal plates | Crisp archival paper / off-white matte plates |
| **Housings / Chrome Strips** | Subtle neutral anodized aluminum bands | Soft neutral satin-aluminum bands |
| **Raised Detented Controls** | Highest neutral surface with crisp top-edge sheen | Brightest matte face with subtle vertical gradient and crisp rim |
| **Primary Ink (`--text`)** | Crisp optical white (never harsh neon bloom) | Deep slate-carbon ink (avoid pure-black heaviness on near-white paper) |
| **Secondary Ink (`--text-soft`)** | Bright anodized silver | Strong graphite charcoal |
| **Tertiary / Chrome Ink (`--muted`)** | High-legibility neutral slate (strong enough for small uppercase mono) | Firm muted graphite |
| **Disabled Ink (`--text-disabled`)** | Subdued slate for disabled controls (replaces ad-hoc opacity dimming) | Subdued warm-neutral gray for disabled controls |

### Contrast Targets

Aim above typical SaaS minimums—legibility is core to precision optics:

- **Primary text & code:** Keep default prose, code identifiers, and unchanged diff lines on **primary ink** (not downgraded to secondary/muted ink). Target strong perceptual contrast across both modes (Light mode comfortable deep carbon rather than pure `#000`).
- **Syntax & operators:** Give operators at least secondary-ink contrast; keep syntax pigments balanced against each other and comfortably readable on both plain code recesses and tinted diff washes.
- **Labels, metadata & comments:** Target **WCAG ≥ 5.5:1** on primary surfaces and comfortable APCA contrast (**`Lc ≥ 58` dark, `Lc ≥ 70` light**), especially for `12px` uppercase monospace labels.
- **No stacked dimming on resting text:** Avoid lowering `opacity` on already-muted tokens for readable chrome; reserve strong dimming for genuinely disabled controls.

### The 90/10 Rule & Flat Enamel Accents

Keep roughly 90% of the UI chrome achromatic. Reserve saturated color strictly for **flat painted-enamel** state and meaning—**zero glowing LED `box-shadow`s**. Tune each pigment separately per polarity so text/icons stay crisp against their surfaces:

| Accent | Semantic Meaning |
| :--- | :--- |
| **Leica Carmine / Swiss Signal Red** | Primary signal, high-attention alerts, active triggers, warnings/errors, conflicts, and destructive markers *(do not overuse on ordinary selection)* |
| **Cyanotype / Survey Blue** | Structural flow, directional links, cross-surface references, and jump targets |
| **Optical Viridian** | Inspired by Zeiss/Nikon lens multi-coatings and drafting ink; marks confirmed/verified states, elevated annotation layers, and structural contours |

### Signal Separation & Semantic Tokens

- **Achromatic selection/focus:** Keep ordinary selection and focus primarily achromatic (elevated surface, crisp rim, high-contrast ink) so it does not collide with semantic signals or errors.
- **Coexisting with colorful primary content:** When primary content already introduces rich color (data visualizations, media, status washes, or highlighted text), differentiate floating layers primarily by **material, elevation, and geometry** (distinct matte plate surface, crisp machined rim, header bar) rather than relying on hue alone.
- **Separate tuning for content washes:** Tune low-saturation content washes and inline status indicators separately from enamel UI flags so every layer remains immediately distinguishable at a glance.
- **Theme-ready semantic tokens:** Define all surfaces, rims, inks, enamel pigments, and content washes via semantic tokens so Dark and Light modes share the exact same component grammar.

---

## 5. Geometry, Layout & Spatial Rhythm

### Corner Radii
- **Interactive controls** (detented stops, switches, inputs, gauges): `2px–4px`
- **Resting plates:** `3px`

### Three-Level Physical Surface Grammar
1. **Recessed tracks & wells (`--recess`):** Darker tone with crisp inset shadow for scale rails, filter wells, search fields, and tabular readouts.
2. **Resting plates (`--plate`):** `1px` machined rim, subtle top-edge light catch, and grounded separation on the workbench.
3. **Raised detents & switches (`--housing-raised`):** Subtle vertical sheen, stronger rim, and physical `1px` press on `:active`.

### Viewport Discipline & Spatial Cues
- **Protect laptop viewports:** Real work happens on 13–16" laptops as well as wide monitors. Keep seams and gaps tight, avoid stacking redundant header bars, and avoid accumulating permanent sidebars.
- **Primary canvas prominence:** Let the primary canvas command visual calm and prominence while auxiliary panels sit slightly quieter in contrast until focused.
- **Honest cartographic cues:** Registration marks, focus brackets, scale rules, and calibrated units are welcome wherever they genuinely aid orientation or encode real data.

---

## 6. Typography & Information Hierarchy

Use typography as the primary tool for organizing dense technical information calmly and legibly.

- **Strict type pairing (no serifs or cursive):**
  - **UI & Prose:** Utilitarian neo-grotesque technical sans (*IBM Plex Sans*).
  - **Data, Labels & Telemetry:** Razor-sharp, high-legibility monospace (*Intel One Mono*).
  - Do **not** use italic serifs, cursive, or literary display fonts for chrome, section headers, or overlay prose.
- **Type scale:**
  - `--text-sm` (`0.8333rem` / `10pt`): Engraved micro-labels, pills, badges, compact controls, and tabular metadata.
  - `--text-med` (`0.9167rem` / `11pt`): Standard UI controls, buttons, inputs, code blocks, and body copy.
  - `--text-lg` (`1rem` / `12pt`): Multi-line text inputs (`Textarea`), empty states, and prominent prose.
  - `--text-xl` (`1.1667rem` / `14pt`): Section and dialog headings.
- **Engraved micro-labels with a high contrast floor:** Style panel titles, section dividers, and metadata as crisp uppercase tracked-out monospace (`0.75rem` / `12px`, wide letter-spacing). Because thin uppercase mono is harder to scan than body sans, keep labels comfortably above typical muted-gray floors in both Light and Dark modes and avoid compounding low `opacity` on resting chrome.
- **Tabular numerals everywhere:** Apply `tabular-nums` to all indices, counts, ratios, timings, and metrics so columns align cleanly and live telemetry stays rock-steady.
- **Distinct typographic registers:** Visually separate *primary data/content*, *structural chrome* (engraved labels, datum strips), and *annotation/conversational prose* (clean sans typography with crisp inline tokens and link chips).

---

## 7. Balance, Calibration & Anti-Patterns

### Creative Tensions to Balance
- **Physical yet modern:** Ground controls in crisp mechanical depth and detents without sliding into heavy skeuomorphism.
- **Metaphor-informed yet plainspoken:** Let precision optics and cartography guide the feel without forcing literal thematic jargon into UI copy.
- **Awake yet calm:** Maintain crisp contrast and distinct surface separation so dark mode feels like a well-lit studio table rather than a dim lullaby.
- **Capable yet uncluttered:** Make secondary tools and overlay layers reachable from everywhere while letting them float cleanly and tuck out of the way.

### Explicit Anti-Patterns to Avoid
- **No disconnected round-tripping:** Avoid forcing users to leave their primary workspace to describe or manipulate what is already on screen, or teleporting inline actions away from the user's point of focus.
- **No buried escape-hatch menus:** Core workflows should feel ambient and symmetric across surfaces rather than hidden inside bolted-on right-click context menus.
- **No unbounded overlay clutter:** Floating panels and annotations must stay shallow, dismissible, and cleanly tuckable so primary content remains unobstructed over long sessions.
- **No literal costume or decorative noise:** Avoid thematic jargon where plain words are clearer, and avoid purely decorative cartographic embellishments that do not encode real data.
- **No alien minimalism:** Avoid overly sparse, sterile, or precious facades that hide affordances.
- **No military field tech:** Avoid olive-brown gunmetal grays, tactical orange/amber palettes, and glowing LED indicator bars.
- **No generic web-design clichés:** Avoid italic literary serif headers, generic left-bordered callout cards, and decorative "Ready" badges with glowing green dots.
- **No drab corporate SaaS:** Avoid cool blue-slate dark mode, Jira-style key-value inspector forms, generic rounded suggestion chips, and bolted-on prompt boxes.

---

## 8. Implementation Checklist

Before shipping a screen or component, verify:

1. **Tactile & non-literal fit:** Do interactive controls feel like satisfying, human-scale hardware and do static structures read with cartographic clarity—while keeping labels plainspoken and all visual motifs data-backed?
2. **Direct, non-disruptive interaction:** Can users act directly on content with shallow, non-reflowing overlays that tuck or dismiss cleanly without stealing focus or scroll?
3. **Spatial continuity & orientation:** Can users jump across views and references—and spring back—without losing context or their place?
4. **Flat, collision-free color:** Is every saturated pigment flat (zero neon glow) with clean material, elevation, and color separation between UI signals, floating layers, and colorful primary content?
5. **Material honesty & viewport discipline:** Does Dark Mode feel like neutral matte carbon and Light Mode like crisp archival paper and satin aluminum, with tight chrome leaving generous room for the primary canvas on laptop screens?
6. **Legibility & welcoming rigor:** Do labels meet a comfortable contrast floor, use tabular numerals for live metrics, and orient newcomers within seconds while rewarding keyboard mastery?
