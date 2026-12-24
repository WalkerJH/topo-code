/**
 * Swiss-style topographic survey canvas backing the task detail header.
 *
 * Stationary `+` survey registration markers are always visible. Tasks with
 * content (`showTerrain = true`) also display their persistent, deterministic
 * alpine iso-contours as a visual identity. While an agent is running, the
 * passing light wave and tool-call survey stations (△ read/explore,
 * □ edit/write/shell, × error) quickly fade in, and fade smoothly back out
 * when the agent stops, parking the animation loop cleanly.
 */
import type React from "react";
import { useEffect, useRef } from "react";

export type SurveyPhase = "idle" | "thinking" | "tool" | "streaming" | "error";

export type SurveyStationKind = "read" | "edit" | "shell";

export interface TopoSurveyStation {
  id: string;
  kind: SurveyStationKind;
  running: boolean;
  isError?: boolean;
}

export interface TopoSurveyCanvasProps {
  /** Seed for deterministic terrain shape (e.g. sessionId or repo path). */
  seed: string;
  /** Current lifecycle phase of the task. */
  phase: SurveyPhase;
  /** Tool-call survey stations from the current/latest turn (oldest -> newest). */
  stations?: readonly TopoSurveyStation[];
  /** Whether to render the task's persistent topo contours (false for blank new tasks). */
  showTerrain?: boolean;
  /** Lower-contrast archival rendering for new, resolved, or read-only headers. */
  muted?: boolean;
  className?: string;
}

interface TerrainField {
  cols: number;
  rows: number;
  values: Float32Array;
}

interface ContourLevel {
  level: number;
  index: boolean;
}

// 7 evenly spaced elevation bands; every 3rd is a bolder Swiss index contour.
const CONTOUR_LEVELS: readonly ContourLevel[] = [
  { level: 0.16, index: false },
  { level: 0.27, index: false },
  { level: 0.38, index: true },
  { level: 0.49, index: false },
  { level: 0.6, index: false },
  { level: 0.71, index: true },
  { level: 0.82, index: false },
];

const TICK_SPACING_PX = 40;
const MAX_VISIBLE_COMPLETED = 24;
const FADE_IN_DURATION_SEC = 0.28;
const FADE_OUT_DURATION_SEC = 0.5;

function smoothstep(t: number): number {
  const clamped = Math.max(0, Math.min(1, t));
  return clamped * clamped * (3 - 2 * clamped);
}

// R2 quasirandom sequence constants for non-clumping 2D station placement.
const R2_ALPHA_X = 0.7548776662466927;
const R2_ALPHA_Y = 0.5698402909980532;

function isActivePhase(phase: SurveyPhase): boolean {
  return phase === "thinking" || phase === "tool" || phase === "streaming";
}

function hashString(input: string): number {
  let h = 2166136261;
  for (let i = 0; i < input.length; i++) {
    h ^= input.charCodeAt(i);
    h = Math.imul(h, 16777619);
  }
  return h >>> 0;
}

function hash2(ix: number, iy: number, seed: number): number {
  let h = Math.imul(ix, 374761393) ^ Math.imul(iy, 668265263) ^ seed;
  h = Math.imul(h ^ (h >>> 13), 1274126177);
  return ((h ^ (h >>> 16)) >>> 0) / 4294967296;
}

function fade(t: number): number {
  return t * t * t * (t * (t * 6 - 15) + 10);
}

function lerp(a: number, b: number, t: number): number {
  return a + (b - a) * t;
}

/** Smooth 2D value noise in [0, 1]. */
function noise2(x: number, y: number, seed: number): number {
  const ix = Math.floor(x);
  const iy = Math.floor(y);
  const fx = fade(x - ix);
  const fy = fade(y - iy);

  const n00 = hash2(ix, iy, seed);
  const n10 = hash2(ix + 1, iy, seed);
  const n01 = hash2(ix, iy + 1, seed);
  const n11 = hash2(ix + 1, iy + 1, seed);

  const nx0 = lerp(n00, n10, fx);
  const nx1 = lerp(n01, n11, fx);
  return lerp(nx0, nx1, fy);
}

/** Soft-rounded ridge shaping to avoid sharp jagged creases. */
function softRidge(n: number): number {
  const d = n * 2 - 1;
  return 1 - Math.sqrt(d * d + 0.09);
}

/** Clamped 3x3 binomial blur pass for graceful hand-engraved contour curves. */
function smoothField(
  src: Float32Array,
  cols: number,
  rows: number,
): Float32Array {
  const dst = new Float32Array(src.length);
  for (let r = 0; r < rows; r++) {
    const rUp = Math.max(0, r - 1);
    const rDn = Math.min(rows - 1, r + 1);
    for (let c = 0; c < cols; c++) {
      const cLt = Math.max(0, c - 1);
      const cRt = Math.min(cols - 1, c + 1);
      const sum =
        src[rUp * cols + cLt] +
        src[rUp * cols + c] * 2 +
        src[rUp * cols + cRt] +
        src[r * cols + cLt] * 2 +
        src[r * cols + c] * 4 +
        src[r * cols + cRt] * 2 +
        src[rDn * cols + cLt] +
        src[rDn * cols + c] * 2 +
        src[rDn * cols + cRt];
      dst[r * cols + c] = sum / 16;
    }
  }
  return dst;
}

/**
 * Generates an aspect-aware deterministic 2D alpine terrain field normalized to [0, 1].
 * Scaling noise frequency proportionally with width/height keeps contour curvature
 * natural as the resizable tasks pane widens or narrows.
 */
function buildTerrainField(
  seedStr: string,
  width: number,
  height: number,
): TerrainField {
  const baseSeed = hashString(seedStr);
  const safeW = Math.max(32, width);
  const safeH = Math.max(32, height);
  const cols = Math.max(56, Math.min(180, Math.round(safeW / 3.5)));
  const rows = Math.max(24, Math.min(68, Math.round(safeH / 3.5)));

  let values: Float32Array = new Float32Array(cols * rows);

  const yScale = 1.65;
  const xScale = yScale * (safeW / safeH);
  const offX = ((baseSeed & 0xffff) / 65535) * 31.7;
  const offY = (((baseSeed >>> 16) & 0xffff) / 65535) * 31.7;

  for (let r = 0; r < rows; r++) {
    const ny = (r / (rows - 1)) * yScale + offY;
    for (let c = 0; c < cols; c++) {
      const nx = (c / (cols - 1)) * xScale + offX;
      const base = noise2(nx * 0.62, ny * 0.72, baseSeed);
      const ridge = softRidge(
        noise2(nx * 1.12 + 13.7, ny * 1.18 + 7.3, baseSeed + 101),
      );
      values[r * cols + c] = base * 0.62 + ridge * 0.38;
    }
  }

  values = smoothField(values, cols, rows);
  values = smoothField(values, cols, rows);

  let min = Number.POSITIVE_INFINITY;
  let max = Number.NEGATIVE_INFINITY;
  for (let i = 0; i < values.length; i++) {
    if (values[i] < min) min = values[i];
    if (values[i] > max) max = values[i];
  }
  const span = max - min || 1;
  for (let i = 0; i < values.length; i++) {
    values[i] = (values[i] - min) / span;
  }

  return { cols, rows, values };
}

function interp(v0: number, v1: number, level: number): number {
  const denom = v1 - v0;
  if (Math.abs(denom) < 1e-6) return 0.5;
  const t = (level - v0) / denom;
  return Math.max(0, Math.min(1, t));
}

interface Point2D {
  x: number;
  y: number;
}

/**
 * Extracts stitched, midpoint-quadratic-smoothed contour curves for a single
 * elevation level and appends them to the given Path2D.
 */
function appendSmoothContourPath(
  path: Path2D,
  field: TerrainField,
  level: number,
  width: number,
  height: number,
): void {
  const { cols, rows, values } = field;
  const cellW = width / (cols - 1);
  const cellH = height / (rows - 1);

  const pos = new Map<number, Point2D>();
  const adj = new Map<number, number[]>();

  const horizKey = (r: number, c: number) => (r * cols + c) * 2;
  const vertKey = (r: number, c: number) => (r * cols + c) * 2 + 1;

  const link = (
    k1: number,
    x1: number,
    y1: number,
    k2: number,
    x2: number,
    y2: number,
  ) => {
    if (!pos.has(k1)) pos.set(k1, { x: x1, y: y1 });
    if (!pos.has(k2)) pos.set(k2, { x: x2, y: y2 });
    let list1 = adj.get(k1);
    if (!list1) {
      list1 = [];
      adj.set(k1, list1);
    }
    list1.push(k2);

    let list2 = adj.get(k2);
    if (!list2) {
      list2 = [];
      adj.set(k2, list2);
    }
    list2.push(k1);
  };

  for (let r = 0; r < rows - 1; r++) {
    const row0 = r * cols;
    const row1 = row0 + cols;
    const y0 = r * cellH;
    const y1 = y0 + cellH;

    for (let c = 0; c < cols - 1; c++) {
      const v0 = values[row0 + c];
      const v1 = values[row0 + c + 1];
      const v2 = values[row1 + c + 1];
      const v3 = values[row1 + c];

      const mask =
        (v0 >= level ? 8 : 0) |
        (v1 >= level ? 4 : 0) |
        (v2 >= level ? 2 : 0) |
        (v3 >= level ? 1 : 0);

      if (mask === 0 || mask === 15) continue;

      const x0 = c * cellW;
      const x1 = x0 + cellW;

      const kT = horizKey(r, c);
      const kR = vertKey(r, c + 1);
      const kB = horizKey(r + 1, c);
      const kL = vertKey(r, c);

      const tx = x0 + interp(v0, v1, level) * cellW;
      const ry = y0 + interp(v1, v2, level) * cellH;
      const bx = x0 + interp(v3, v2, level) * cellW;
      const ly = y0 + interp(v0, v3, level) * cellH;

      switch (mask) {
        case 1:
        case 14:
          link(kL, x0, ly, kB, bx, y1);
          break;
        case 2:
        case 13:
          link(kB, bx, y1, kR, x1, ry);
          break;
        case 3:
        case 12:
          link(kL, x0, ly, kR, x1, ry);
          break;
        case 4:
        case 11:
          link(kT, tx, y0, kR, x1, ry);
          break;
        case 6:
        case 9:
          link(kT, tx, y0, kB, bx, y1);
          break;
        case 7:
        case 8:
          link(kL, x0, ly, kT, tx, y0);
          break;
        case 5: {
          const center = (v0 + v1 + v2 + v3) * 0.25;
          if (center >= level) {
            link(kL, x0, ly, kT, tx, y0);
            link(kB, bx, y1, kR, x1, ry);
          } else {
            link(kL, x0, ly, kB, bx, y1);
            link(kT, tx, y0, kR, x1, ry);
          }
          break;
        }
        case 10: {
          const center = (v0 + v1 + v2 + v3) * 0.25;
          if (center >= level) {
            link(kL, x0, ly, kB, bx, y1);
            link(kT, tx, y0, kR, x1, ry);
          } else {
            link(kL, x0, ly, kT, tx, y0);
            link(kB, bx, y1, kR, x1, ry);
          }
          break;
        }
      }
    }
  }

  const visited = new Set<number>();

  const traceChain = (start: number): Point2D[] => {
    const pts: Point2D[] = [];
    let prev = -1;
    let curr = start;
    while (true) {
      visited.add(curr);
      const p = pos.get(curr);
      if (p) pts.push(p);
      const neighbors = adj.get(curr);
      if (!neighbors) break;
      let next = -1;
      for (let i = 0; i < neighbors.length; i++) {
        const cand = neighbors[i];
        if (cand !== prev && !visited.has(cand)) {
          next = cand;
          break;
        }
      }
      if (next === -1) break;
      prev = curr;
      curr = next;
    }
    return pts;
  };

  const emitSmooth = (pts: Point2D[], closed: boolean) => {
    const n = pts.length;
    if (n < 2) return;
    if (n === 2) {
      path.moveTo(pts[0].x, pts[0].y);
      path.lineTo(pts[1].x, pts[1].y);
      return;
    }
    if (closed) {
      const startX = (pts[n - 1].x + pts[0].x) * 0.5;
      const startY = (pts[n - 1].y + pts[0].y) * 0.5;
      path.moveTo(startX, startY);
      for (let i = 0; i < n; i++) {
        const curr = pts[i];
        const next = pts[(i + 1) % n];
        path.quadraticCurveTo(
          curr.x,
          curr.y,
          (curr.x + next.x) * 0.5,
          (curr.y + next.y) * 0.5,
        );
      }
      path.closePath();
    } else {
      path.moveTo(pts[0].x, pts[0].y);
      for (let i = 1; i < n - 1; i++) {
        const curr = pts[i];
        const next = pts[i + 1];
        path.quadraticCurveTo(
          curr.x,
          curr.y,
          (curr.x + next.x) * 0.5,
          (curr.y + next.y) * 0.5,
        );
      }
      path.lineTo(pts[n - 1].x, pts[n - 1].y);
    }
  };

  for (const [key, neighbors] of adj) {
    if (neighbors.length === 1 && !visited.has(key)) {
      emitSmooth(traceChain(key), false);
    }
  }
  for (const key of adj.keys()) {
    if (!visited.has(key)) {
      emitSmooth(traceChain(key), true);
    }
  }
}

interface ContourGeometry {
  minorPath: Path2D;
  indexPath: Path2D;
}

function buildContourGeometry(
  field: TerrainField,
  width: number,
  height: number,
): ContourGeometry {
  const minorPath = new Path2D();
  const indexPath = new Path2D();
  for (const item of CONTOUR_LEVELS) {
    appendSmoothContourPath(
      item.index ? indexPath : minorPath,
      field,
      item.level,
      width,
      height,
    );
  }
  return { minorPath, indexPath };
}

/** Aligns a stroke center to exact physical device pixel boundaries. */
function snapLine(cssCoord: number, cssLineWidth: number, dpr: number): number {
  const devW = Math.max(1, Math.round(cssLineWidth * dpr));
  const devC = cssCoord * dpr;
  const snappedDev = devW % 2 === 1 ? Math.floor(devC) + 0.5 : Math.round(devC);
  return snappedDev / dpr;
}

/** Draws a stationary, pixel-snapped coordinate grid of `+` survey ticks. */
function drawSurveyTicks(
  ctx: CanvasRenderingContext2D,
  width: number,
  height: number,
  dpr: number,
  color: string,
  isLight: boolean,
  scaleAlpha: number,
): void {
  const arm = 2.5;
  const colCount = Math.max(2, Math.floor((width - 24) / TICK_SPACING_PX) + 1);
  const rowCount = Math.max(2, Math.floor((height - 16) / TICK_SPACING_PX) + 1);
  const startX = (width - (colCount - 1) * TICK_SPACING_PX) * 0.5;
  const startY = (height - (rowCount - 1) * TICK_SPACING_PX) * 0.5;

  ctx.beginPath();
  for (let row = 0; row < rowCount; row++) {
    const py = snapLine(startY + row * TICK_SPACING_PX, 1, dpr);
    for (let col = 0; col < colCount; col++) {
      const px = snapLine(startX + col * TICK_SPACING_PX, 1, dpr);
      ctx.moveTo(px - arm, py);
      ctx.lineTo(px + arm, py);
      ctx.moveTo(px, py - arm);
      ctx.lineTo(px, py + arm);
    }
  }
  ctx.strokeStyle = color;
  ctx.globalAlpha = (isLight ? 0.19 : 0.13) * scaleAlpha;
  ctx.lineWidth = 1;
  ctx.stroke();
}

function traceStationShape(
  ctx: CanvasRenderingContext2D,
  kind: SurveyStationKind,
  x: number,
  y: number,
  r: number,
): void {
  ctx.beginPath();
  if (kind === "edit" || kind === "shell") {
    // Square survey monument for file edits, writes, and shell commands.
    const half = r * 0.78;
    ctx.rect(x - half, y - half, half * 2, half * 2);
  } else {
    // Classic triangulation triangle for read/search/explore calls.
    ctx.moveTo(x, y - r);
    ctx.lineTo(x + r * 0.866, y + r * 0.58);
    ctx.lineTo(x - r * 0.866, y + r * 0.58);
    ctx.closePath();
  }
}

interface RgbColor {
  r: number;
  g: number;
  b: number;
}

function rgba(c: RgbColor, alpha: number): string {
  return `rgba(${c.r}, ${c.g}, ${c.b}, ${alpha})`;
}

interface ThemePalette {
  isLight: boolean;
  contour: string;
  contourLightRgb: RgbColor;
  tick: string;
  viridian: string;
  viridianStrong: string;
  amber: string;
  surfaceBg: string;
}

function readThemeColors(el: HTMLElement): ThemePalette {
  const isLight = document.documentElement.dataset.theme === "light";
  const cs = getComputedStyle(el);
  const tick =
    cs.getPropertyValue("--muted").trim() || (isLight ? "#525a66" : "#9ea6b3");
  const viridian =
    cs.getPropertyValue("--viridian").trim() ||
    (isLight ? "#11725c" : "#34b393");
  const viridianStrong =
    cs.getPropertyValue("--viridian-strong").trim() ||
    (isLight ? "#0e5a49" : "#5ccab0");
  const amber =
    cs.getPropertyValue("--amber").trim() || (isLight ? "#855b10" : "#d9a441");
  const surfaceBg =
    cs.getPropertyValue("--bg").trim() || (isLight ? "#f4f5f7" : "#101114");
  const contour = isLight ? "#7c654a" : "#b8a386";
  const contourLightRgb: RgbColor = isLight
    ? { r: 74, g: 52, b: 28 }
    : { r: 238, g: 226, b: 204 };

  return {
    isLight,
    contour,
    contourLightRgb,
    tick,
    viridian,
    viridianStrong,
    amber,
    surfaceBg,
  };
}

/**
 * Deterministic R2 quasirandom station coordinates biased into the open header
 * terrain band, avoiding the top-right status cartouche and outer rims.
 */
function stationPosition(
  index: number,
  seedHash: number,
  width: number,
  height: number,
): Point2D {
  const padX = Math.min(22, width * 0.06);
  const topBand = Math.min(28, height * 0.28);
  const bottomBand = Math.min(26, height * 0.26);
  const spanX = Math.max(1, width - padX * 2);
  const spanY = Math.max(8, height - topBand - bottomBand);

  const seedU = ((seedHash & 0xffff) / 65536) * 0.97 + 0.015;
  const seedV = (((seedHash >>> 16) & 0xffff) / 65536) * 0.97 + 0.015;

  const u = (seedU + (index + 1) * R2_ALPHA_X) % 1;
  const v = (seedV + (index + 1) * R2_ALPHA_Y) % 1;

  const x = padX + u * spanX;
  let y = topBand + v * spanY;

  // Keep marks clear of the top-right status cartouche (~136px x 34px).
  const cartoucheLeft = width - Math.min(144, width * 0.42);
  if (x > cartoucheLeft && y < 38) {
    y = Math.min(height - bottomBand, 38 + v * Math.max(8, spanY - 12));
  }

  return { x, y };
}

interface MarkTiming {
  firstSeen: number;
  completedAt: number | null;
}

interface VisibleStation {
  station: TopoSurveyStation;
  pos: Point2D;
  index: number;
  completedRank: number;
}

export const TopoSurveyCanvas: React.FC<TopoSurveyCanvasProps> = ({
  seed,
  phase,
  stations = [],
  showTerrain = true,
  muted = false,
  className,
}) => {
  const wrapRef = useRef<HTMLDivElement | null>(null);
  const canvasRef = useRef<HTMLCanvasElement | null>(null);

  const phaseRef = useRef<SurveyPhase>(phase);
  const stationsRef = useRef<readonly TopoSurveyStation[]>(stations);
  const showTerrainRef = useRef<boolean>(showTerrain);
  const mutedRef = useRef<boolean>(muted);
  const syncAnimationRef = useRef<(() => void) | null>(null);

  useEffect(() => {
    phaseRef.current = phase;
    stationsRef.current = stations;
    showTerrainRef.current = showTerrain;
    mutedRef.current = muted;
    syncAnimationRef.current?.();
  }, [phase, stations, showTerrain, muted]);

  useEffect(() => {
    const wrap = wrapRef.current;
    const canvas = canvasRef.current;
    if (!wrap || !canvas) return;
    const ctx = canvas.getContext("2d");
    if (!ctx) return;

    const seedKey = seed.trim() || "topo-default";
    const seedHash = hashString(seedKey);

    let width = 0;
    let height = 0;
    let dpr = 1;
    let geometry: ContourGeometry | null = null;
    let colors = readThemeColors(wrap);

    const markTimings = new Map<string, MarkTiming>();
    let hydratedMarks = false;
    let cachedStations: readonly TopoSurveyStation[] = [];

    const reducedMotion = window.matchMedia(
      "(prefers-reduced-motion: reduce)",
    ).matches;

    const isEffectivelyActive = () =>
      isActivePhase(phaseRef.current) && !mutedRef.current;

    // Continuous fade progress in [0, 1]. Starts at 0 on seed mount so idle tasks
    // never flash contours, while newly started or active tasks quickly fade in
    // (or snap immediately under reduced motion).
    let fadeProgress = reducedMotion && isEffectivelyActive() ? 1 : 0;
    // Continuous wave phase in [0, 1) so speed shifts between phases stay seamless.
    let wavePhase = 0;
    let elapsedSec = 0;
    let rafId = 0;
    let lastTimestamp: number | null = null;

    const syncMarkTimings = (nowSec: number) => {
      const list = stationsRef.current;
      const active = isEffectivelyActive();
      if (active) {
        cachedStations = list;
      } else if (list.length > 0) {
        cachedStations = list;
      } else if (fadeProgress <= 0.001) {
        cachedStations = [];
      }

      const activeList = active
        ? list
        : list.length > 0
          ? list
          : cachedStations;
      const liveIds = new Set<string>();
      for (const st of activeList) {
        liveIds.add(st.id);
        const existing = markTimings.get(st.id);
        if (!existing) {
          if (!hydratedMarks && !st.running) {
            markTimings.set(st.id, { firstSeen: -10, completedAt: -10 });
          } else {
            markTimings.set(st.id, {
              firstSeen: nowSec,
              completedAt: st.running ? null : nowSec,
            });
          }
        } else if (!st.running && existing.completedAt === null) {
          existing.completedAt = nowSec;
        }
      }
      if (markTimings.size > liveIds.size) {
        for (const key of markTimings.keys()) {
          if (!liveIds.has(key)) markTimings.delete(key);
        }
      }
      hydratedMarks = true;
    };

    const syncSize = () => {
      const rect = wrap.getBoundingClientRect();
      const nextW = Math.max(1, Math.round(rect.width));
      const nextH = Math.max(1, Math.round(rect.height));
      const nextDpr = window.devicePixelRatio || 1;
      if (
        nextW === width &&
        nextH === height &&
        nextDpr === dpr &&
        geometry !== null
      ) {
        return;
      }

      width = nextW;
      height = nextH;
      dpr = nextDpr;
      canvas.width = Math.round(width * dpr);
      canvas.height = Math.round(height * dpr);
      const field = buildTerrainField(seedKey, width, height);
      geometry = buildContourGeometry(field, width, height);
    };

    const drawStations = (
      scanX: number | null,
      nowSec: number,
      visAlpha: number,
    ) => {
      const list = isEffectivelyActive()
        ? stationsRef.current
        : stationsRef.current.length > 0
          ? stationsRef.current
          : cachedStations;
      if (list.length === 0 || visAlpha <= 0.001) return;

      let completedCount = 0;
      for (const st of list) {
        if (!st.running) completedCount++;
      }
      const skipCompleted = Math.max(0, completedCount - MAX_VISIBLE_COMPLETED);
      let seenCompleted = 0;

      const visible: VisibleStation[] = [];
      for (let i = 0; i < list.length; i++) {
        const st = list[i];
        let completedRank = 0;
        if (!st.running) {
          if (seenCompleted < skipCompleted) {
            seenCompleted++;
            continue;
          }
          completedRank = seenCompleted - skipCompleted;
          seenCompleted++;
        }
        visible.push({
          station: st,
          pos: stationPosition(i, seedHash, width, height),
          index: i,
          completedRank,
        });
      }

      if (visible.length === 0) return;

      ctx.lineCap = "round";
      ctx.lineJoin = "round";
      const visibleCompletedTotal = Math.min(
        completedCount,
        MAX_VISIBLE_COMPLETED,
      );

      for (const entry of visible) {
        const { station, pos, index, completedRank } = entry;
        const timing = markTimings.get(station.id);

        let scanHighlight = 0;
        if (scanX !== null) {
          const scanDist = Math.abs(pos.x - scanX);
          scanHighlight =
            scanDist < 60
              ? Math.exp(-(scanDist * scanDist) / (2 * 22 * 22))
              : 0;
        }

        if (station.running) {
          const age = timing ? Math.max(0, nowSec - timing.firstSeen) : 1;

          // Shape-matched one-shot lock-in ripple on tool start.
          if (age < 0.7) {
            const t = age / 0.7;
            const eased = 1 - (1 - t) * (1 - t);
            traceStationShape(ctx, station.kind, pos.x, pos.y, 4 + eased * 9.5);
            ctx.strokeStyle = colors.viridianStrong;
            ctx.lineWidth = 1;
            ctx.globalAlpha = (1 - t) * 0.58 * visAlpha;
            ctx.stroke();
          }

          const breath = 0.76 + 0.24 * Math.sin(nowSec * 2.8 + index * 1.1);
          const alpha =
            Math.min(1, breath * 0.94 + scanHighlight * 0.16) * visAlpha;

          traceStationShape(ctx, station.kind, pos.x, pos.y, 3.8);
          ctx.fillStyle = colors.surfaceBg;
          ctx.globalAlpha = 0.8 * visAlpha;
          ctx.fill();
          ctx.strokeStyle = colors.viridianStrong;
          ctx.lineWidth = 1.3;
          ctx.globalAlpha = alpha;
          ctx.stroke();
        } else {
          const recency =
            visibleCompletedTotal <= 1
              ? 1
              : completedRank / (visibleCompletedTotal - 1);
          const doneAge =
            timing && timing.completedAt !== null
              ? Math.max(0, nowSec - timing.completedAt)
              : 10;
          const settleBoost = doneAge < 0.45 ? (1 - doneAge / 0.45) * 0.34 : 0;

          const baseAlpha = 0.28 + recency * 0.4;
          const alpha =
            Math.min(0.96, baseAlpha + scanHighlight * 0.5 + settleBoost) *
            visAlpha;

          if (station.isError) {
            const arm = 2.7;
            ctx.beginPath();
            ctx.moveTo(pos.x - arm, pos.y - arm);
            ctx.lineTo(pos.x + arm, pos.y + arm);
            ctx.moveTo(pos.x + arm, pos.y - arm);
            ctx.lineTo(pos.x - arm, pos.y + arm);
            ctx.strokeStyle = colors.amber;
            ctx.lineWidth = 1.35;
            ctx.globalAlpha = Math.min(0.95, alpha + 0.16 * visAlpha);
            ctx.stroke();
          } else {
            traceStationShape(ctx, station.kind, pos.x, pos.y, 3.2);
            ctx.fillStyle = colors.surfaceBg;
            ctx.globalAlpha = 0.72 * visAlpha;
            ctx.fill();
            ctx.strokeStyle =
              scanHighlight > 0.28 ? colors.viridianStrong : colors.viridian;
            ctx.lineWidth = 1.15;
            ctx.globalAlpha = alpha;
            ctx.stroke();
          }
        }
      }
    };

    const drawFrame = (
      scanX: number | null,
      waveHalfW: number,
      wavePeakScale: number,
      nowSec: number,
      visAlpha: number,
    ) => {
      if (width <= 0 || height <= 0 || !geometry) return;
      syncMarkTimings(nowSec);

      const isMuted = mutedRef.current;
      const hasTerrain = showTerrainRef.current;

      ctx.save();
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
      ctx.clearRect(0, 0, width, height);

      // 1. Pixel-snapped `+` survey registration grid (always present).
      drawSurveyTicks(
        ctx,
        width,
        height,
        dpr,
        colors.tick,
        colors.isLight,
        isMuted ? 0.68 : 0.85 + 0.15 * visAlpha,
      );

      // 2. Persistent engraved iso-contours for tasks with content.
      if (hasTerrain) {
        const contourScale = isMuted ? 0.65 : 0.88 + 0.18 * visAlpha;
        ctx.lineCap = "round";
        ctx.lineJoin = "round";
        ctx.strokeStyle = colors.contour;

        ctx.lineWidth = 0.9;
        ctx.globalAlpha = (colors.isLight ? 0.24 : 0.2) * contourScale;
        ctx.stroke(geometry.minorPath);

        ctx.lineWidth = 1.35;
        ctx.globalAlpha = (colors.isLight ? 0.46 : 0.42) * contourScale;
        ctx.stroke(geometry.indexPath);

        // 3. Passing warm light wave gliding across contours while active.
        const effectiveWavePeak = wavePeakScale * visAlpha;
        if (scanX !== null && effectiveWavePeak > 0.01) {
          const bandLeft = scanX - waveHalfW;
          const bandRight = scanX + waveHalfW;
          const clipLeft = Math.max(0, bandLeft);
          const clipRight = Math.min(width, bandRight);
          if (clipRight > clipLeft) {
            const makeBellGrad = (peakAlpha: number) => {
              const grad = ctx.createLinearGradient(bandLeft, 0, bandRight, 0);
              grad.addColorStop(0, rgba(colors.contourLightRgb, 0));
              grad.addColorStop(
                0.18,
                rgba(colors.contourLightRgb, peakAlpha * 0.16),
              );
              grad.addColorStop(
                0.36,
                rgba(colors.contourLightRgb, peakAlpha * 0.68),
              );
              grad.addColorStop(0.5, rgba(colors.contourLightRgb, peakAlpha));
              grad.addColorStop(
                0.64,
                rgba(colors.contourLightRgb, peakAlpha * 0.68),
              );
              grad.addColorStop(
                0.82,
                rgba(colors.contourLightRgb, peakAlpha * 0.16),
              );
              grad.addColorStop(1, rgba(colors.contourLightRgb, 0));
              return grad;
            };

            ctx.save();
            ctx.beginPath();
            ctx.rect(clipLeft, 0, clipRight - clipLeft, height);
            ctx.clip();

            ctx.strokeStyle = makeBellGrad(
              (colors.isLight ? 0.34 : 0.44) * effectiveWavePeak,
            );
            ctx.lineWidth = 1.05;
            ctx.globalAlpha = 1;
            ctx.stroke(geometry.minorPath);

            ctx.strokeStyle = makeBellGrad(
              (colors.isLight ? 0.64 : 0.84) * effectiveWavePeak,
            );
            ctx.lineWidth = 1.6;
            ctx.globalAlpha = 1;
            ctx.stroke(geometry.indexPath);

            ctx.restore();
          }
        }
      }

      // 4. Survey stations (fade in/out with agent activity).
      if (visAlpha > 0.001) {
        drawStations(scanX, nowSec, visAlpha);
      }

      ctx.restore();
    };

    const drawStatic = () => {
      const visAlpha = smoothstep(fadeProgress);
      drawFrame(
        visAlpha > 0.001 ? width * 0.56 : null,
        84,
        visAlpha > 0.001 ? 0.85 : 0,
        elapsedSec,
        visAlpha,
      );
    };

    const needsAnimation = () => {
      if (reducedMotion || document.hidden) return false;
      return isEffectivelyActive() || fadeProgress > 0.001;
    };

    const stop = () => {
      if (rafId) {
        window.cancelAnimationFrame(rafId);
        rafId = 0;
      }
      lastTimestamp = null;
    };

    const tick = (now: number) => {
      let dt = 0;
      if (lastTimestamp !== null) {
        dt = Math.min(0.1, (now - lastTimestamp) / 1000);
        elapsedSec += dt;
      }
      lastTimestamp = now;

      const active = isEffectivelyActive();
      if (active) {
        fadeProgress = Math.min(1, fadeProgress + dt / FADE_IN_DURATION_SEC);
      } else {
        fadeProgress = Math.max(0, fadeProgress - dt / FADE_OUT_DURATION_SEC);
      }

      if (!active && fadeProgress <= 0.001) {
        fadeProgress = 0;
        cachedStations = [];
        drawStatic();
        stop();
        return;
      }

      const currentPhase = phaseRef.current;
      const cycleSec =
        currentPhase === "tool"
          ? 8.5
          : currentPhase === "streaming"
            ? 13.5
            : 10.2;
      const waveHalfW = currentPhase === "streaming" ? 96 : 80;
      const peakScale = currentPhase === "streaming" ? 0.72 : 1;

      wavePhase = (wavePhase + dt / cycleSec) % 1;
      const travel = width + waveHalfW * 2;
      const scanX = -waveHalfW + wavePhase * travel;
      drawFrame(
        scanX,
        waveHalfW,
        peakScale,
        elapsedSec,
        smoothstep(fadeProgress),
      );

      if (needsAnimation()) {
        rafId = window.requestAnimationFrame(tick);
      } else {
        stop();
      }
    };

    const syncAnimation = () => {
      const active = isEffectivelyActive();
      if (reducedMotion) {
        fadeProgress = active ? 1 : 0;
        if (!active) cachedStations = [];
        stop();
        drawStatic();
        return;
      }

      if (needsAnimation()) {
        if (!rafId) {
          lastTimestamp = null;
          rafId = window.requestAnimationFrame(tick);
        }
      } else {
        fadeProgress = active ? 1 : 0;
        if (!active) cachedStations = [];
        stop();
        drawStatic();
      }
    };

    syncAnimationRef.current = syncAnimation;

    syncSize();
    syncAnimation();

    const onVisibilityChange = () => {
      if (document.hidden) {
        stop();
      } else {
        if (!isEffectivelyActive()) {
          fadeProgress = 0;
          cachedStations = [];
        }
        syncAnimation();
      }
    };

    const resizeObserver = new ResizeObserver(() => {
      syncSize();
      if (!rafId) {
        drawStatic();
      }
    });
    resizeObserver.observe(wrap);

    const themeObserver = new MutationObserver(() => {
      colors = readThemeColors(wrap);
      if (!rafId) {
        drawStatic();
      }
    });
    themeObserver.observe(document.documentElement, {
      attributes: true,
      attributeFilter: ["data-theme", "class", "style"],
    });

    document.addEventListener("visibilitychange", onVisibilityChange);

    return () => {
      syncAnimationRef.current = null;
      stop();
      resizeObserver.disconnect();
      themeObserver.disconnect();
      document.removeEventListener("visibilitychange", onVisibilityChange);
    };
  }, [seed]);

  return (
    <div ref={wrapRef} className={className} aria-hidden="true">
      <canvas
        ref={canvasRef}
        style={{ width: "100%", height: "100%", display: "block" }}
      />
    </div>
  );
};
