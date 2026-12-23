/**
 * Stationary Swiss-style topographic wait canvas with an Optical Viridian
 * transit hairline and real-time tool-call survey stations, rendered in place
 * of the disabled task composer textarea while an agent turn is running.
 *
 * Pipeline:
 * 1. Precompute a deterministic 2D alpine heightfield once per session seed so
 *    each running session has a recognizable, stationary spatial fingerprint.
 * 2. Extract elevation iso-contours via Marching Squares, stitch cell segments
 *    into continuous polylines, smooth them with midpoint quadratic Bezier
 *    curves, and cache them as crisp Path2D geometry on resize.
 * 3. Animate a steady 1px Optical Viridian transit hairline gliding left-to-right
 *    across the static map—illuminating contours and sampling index-contour
 *    intersections as it passes—while plotting parallel-native survey stations
 *    for the current turn's tool calls.
 * 4. Overlay the map-legend cartouche cycling through surveying status verbs.
 */
import type React from "react";
import { useEffect, useMemo, useRef, useState } from "react";
import styles from "./AgentPane.module.css";

export interface TopoToolActivity {
  id: string;
  running: boolean;
  isError?: boolean;
}

export interface TopoWaitCanvasProps {
  /** Seed for deterministic terrain shape (e.g. sessionId). */
  seed?: string | null;
  /** Tool calls from the current running turn (oldest -> newest). */
  toolCalls?: readonly TopoToolActivity[];
  className?: string;
}

const SURVEY_VERBS: readonly string[] = [
  "Surveying",
  "Triangulating",
  "Charting",
  "Wayfinding",
  "Contouring",
  "Sighting",
  "Scouting",
  "Traversing",
  "Sounding",
  "Reconnoitering",
  "Levelling",
  "Plotting",
  "Orienting",
  "Bearing",
];

const VERB_ROTATE_MS = 7500;
const VERB_FADE_MS = 500;

interface TerrainField {
  cols: number;
  rows: number;
  values: Float32Array;
}

interface ContourLevel {
  level: number;
  index: boolean;
}

// 7 clean, evenly spaced elevation bands; every 3rd is a bolder Swiss index contour.
const CONTOUR_LEVELS: readonly ContourLevel[] = [
  { level: 0.16, index: false },
  { level: 0.27, index: false },
  { level: 0.38, index: true },
  { level: 0.49, index: false },
  { level: 0.6, index: false },
  { level: 0.71, index: true },
  { level: 0.82, index: false },
];

const INDEX_LEVELS = CONTOUR_LEVELS.filter((item) => item.index).map(
  (item) => item.level,
);

const GRID_COLS = 144;
const GRID_ROWS = 36;
const TICK_SPACING_PX = 44;
const TRANSIT_CYCLE_SECONDS = 11;
const MAX_VISIBLE_COMPLETED = 28;

// R2 quasirandom sequence constants for non-clumping 2D station placement.
const R2_ALPHA_X = 0.7548776662466927;
const R2_ALPHA_Y = 0.5698402909980532;

function traceTriangle(
  ctx: CanvasRenderingContext2D,
  x: number,
  y: number,
  r: number,
): void {
  ctx.beginPath();
  ctx.moveTo(x, y - r);
  ctx.lineTo(x + r * 0.866, y + r * 0.58);
  ctx.lineTo(x - r * 0.866, y + r * 0.58);
  ctx.closePath();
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
 * Generates a deterministic 2D alpine terrain field normalized to [0, 1].
 * Two low-frequency smooth octaves + binomial smoothing yield sweeping,
 * calm Swiss cartographic contours unique to each session seed.
 */
function buildTerrainField(seedStr: string): TerrainField {
  const baseSeed = hashString(seedStr);
  let values: Float32Array = new Float32Array(GRID_COLS * GRID_ROWS);

  const xScale = 4.2;
  const yScale = 1.4;
  // Offset noise domain per seed so nearby hashes still look completely distinct.
  const offX = ((baseSeed & 0xffff) / 65535) * 31.7;
  const offY = (((baseSeed >>> 16) & 0xffff) / 65535) * 31.7;

  for (let r = 0; r < GRID_ROWS; r++) {
    const ny = (r / (GRID_ROWS - 1)) * yScale + offY;
    for (let c = 0; c < GRID_COLS; c++) {
      const nx = (c / (GRID_COLS - 1)) * xScale + offX;

      const base = noise2(nx * 0.62, ny * 0.72, baseSeed);
      const ridge = softRidge(
        noise2(nx * 1.12 + 13.7, ny * 1.18 + 7.3, baseSeed + 101),
      );

      values[r * GRID_COLS + c] = base * 0.62 + ridge * 0.38;
    }
  }

  values = smoothField(values, GRID_COLS, GRID_ROWS);
  values = smoothField(values, GRID_COLS, GRID_ROWS);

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

  return { cols: GRID_COLS, rows: GRID_ROWS, values };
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
      const v0 = values[row0 + c]; // top-left
      const v1 = values[row0 + c + 1]; // top-right
      const v2 = values[row1 + c + 1]; // bottom-right
      const v3 = values[row1 + c]; // bottom-left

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

  // Walk open chains (boundary endpoints with degree 1) first.
  for (const [key, neighbors] of adj) {
    if (neighbors.length === 1 && !visited.has(key)) {
      emitSmooth(traceChain(key), false);
    }
  }
  // Walk remaining closed loops.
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

/** Finds exact Y coordinates where a vertical hairline at scanX crosses index contours. */
function sampleIndexCrossings(
  field: TerrainField,
  scanX: number,
  width: number,
  height: number,
  out: number[],
): void {
  out.length = 0;
  if (scanX < 0 || scanX > width) return;

  const { cols, rows, values } = field;
  const fc = (scanX / width) * (cols - 1);
  const c0 = Math.max(0, Math.min(cols - 2, Math.floor(fc)));
  const c1 = c0 + 1;
  const tx = fc - c0;
  const cellH = height / (rows - 1);

  let prevVal = lerp(values[c0], values[c1], tx);
  for (let r = 0; r < rows - 1; r++) {
    const nextRow = (r + 1) * cols;
    const nextVal = lerp(values[nextRow + c0], values[nextRow + c1], tx);
    for (let li = 0; li < INDEX_LEVELS.length; li++) {
      const level = INDEX_LEVELS[li];
      const above0 = prevVal >= level;
      const above1 = nextVal >= level;
      if (above0 !== above1) {
        const ty = interp(prevVal, nextVal, level);
        out.push((r + ty) * cellH);
      }
    }
    prevVal = nextVal;
  }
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
  ctx.globalAlpha = isLight ? 0.2 : 0.14;
  ctx.lineWidth = 1;
  ctx.stroke();
}

interface RgbColor {
  r: number;
  g: number;
  b: number;
}

function parseCssRgb(color: string, fallback: RgbColor): RgbColor {
  const trimmed = color.trim();
  if (trimmed.startsWith("#")) {
    const hex = trimmed.slice(1);
    if (hex.length === 3) {
      const r = Number.parseInt(hex[0] + hex[0], 16);
      const g = Number.parseInt(hex[1] + hex[1], 16);
      const b = Number.parseInt(hex[2] + hex[2], 16);
      if (!Number.isNaN(r) && !Number.isNaN(g) && !Number.isNaN(b)) {
        return { r, g, b };
      }
    } else if (hex.length >= 6) {
      const r = Number.parseInt(hex.slice(0, 2), 16);
      const g = Number.parseInt(hex.slice(2, 4), 16);
      const b = Number.parseInt(hex.slice(4, 6), 16);
      if (!Number.isNaN(r) && !Number.isNaN(g) && !Number.isNaN(b)) {
        return { r, g, b };
      }
    }
  }
  const match = trimmed.match(/rgba?\(\s*(\d+)\s*,\s*(\d+)\s*,\s*(\d+)/i);
  if (match) {
    return {
      r: Number.parseInt(match[1], 10),
      g: Number.parseInt(match[2], 10),
      b: Number.parseInt(match[3], 10),
    };
  }
  return fallback;
}

function rgba(c: RgbColor, alpha: number): string {
  return `rgba(${c.r}, ${c.g}, ${c.b}, ${alpha})`;
}

interface ThemePalette {
  isLight: boolean;
  contour: string;
  tick: string;
  viridian: string;
  viridianRgb: RgbColor;
  viridianStrong: string;
  viridianStrongRgb: RgbColor;
  amber: string;
  surfaceRecess: string;
}

/**
 * Muted matte cartographic inks (desaturated warm stone / umber) paired with
 * Optical Viridian for the active transit instrument and survey stations.
 */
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
  const surfaceRecess =
    cs.getPropertyValue("--surface-recess").trim() ||
    (isLight ? "#eaedf1" : "#0a0b0d");
  const contour = isLight ? "#7c654a" : "#b8a386";

  return {
    isLight,
    contour,
    tick,
    viridian,
    viridianRgb: parseCssRgb(
      viridian,
      isLight ? { r: 17, g: 114, b: 92 } : { r: 52, g: 179, b: 147 },
    ),
    viridianStrong,
    viridianStrongRgb: parseCssRgb(
      viridianStrong,
      isLight ? { r: 14, g: 90, b: 73 } : { r: 92, g: 202, b: 176 },
    ),
    amber,
    surfaceRecess,
  };
}

/**
 * Computes a deterministic, evenly-distributed (x, y) station coordinate for
 * tool call `index` using a seeded 2D R2 quasirandom sequence, keeping clear
 * of the viewport rim and the bottom-left legend pill.
 */
function stationPosition(
  index: number,
  seedHash: number,
  width: number,
  height: number,
): Point2D {
  const padX = Math.min(20, width * 0.08);
  const padY = Math.min(14, height * 0.16);
  const spanX = Math.max(1, width - padX * 2);
  const spanY = Math.max(1, height - padY * 2);

  const seedU = ((seedHash & 0xffff) / 65536) * 0.97 + 0.015;
  const seedV = (((seedHash >>> 16) & 0xffff) / 65536) * 0.97 + 0.015;

  const u = (seedU + (index + 1) * R2_ALPHA_X) % 1;
  const v = (seedV + (index + 1) * R2_ALPHA_Y) % 1;

  const x = padX + u * spanX;
  let y = padY + v * spanY;

  // Keep marks clear of the bottom-left legend cartouche (~132px x 28px).
  const legendClearX = Math.min(140, width * 0.52);
  const legendClearY = height - 30;
  if (x < legendClearX && y > legendClearY) {
    const upperSpan = Math.max(4, legendClearY - padY);
    y = padY + v * upperSpan;
  }

  return { x, y };
}

interface MarkTiming {
  firstSeen: number;
  completedAt: number | null;
}

export const TopoWaitCanvas: React.FC<TopoWaitCanvasProps> = ({
  seed,
  toolCalls = [],
  className,
}) => {
  const wrapRef = useRef<HTMLDivElement | null>(null);
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const toolCallsRef = useRef<readonly TopoToolActivity[]>(toolCalls);
  const redrawRef = useRef<(() => void) | null>(null);

  // Rotate the starting verb per session so tasks don't always open on the same word.
  const orderedVerbs = useMemo(() => {
    const start =
      hashString(seed?.trim() || "topo-default") % SURVEY_VERBS.length;
    return [...SURVEY_VERBS.slice(start), ...SURVEY_VERBS.slice(0, start)];
  }, [seed]);

  const [verbIdx, setVerbIdx] = useState(0);
  const [verbFading, setVerbFading] = useState(false);

  useEffect(() => {
    setVerbIdx(0);
    setVerbFading(false);
    let fadeTimeoutId = 0;
    const intervalId = window.setInterval(() => {
      setVerbFading(true);
      fadeTimeoutId = window.setTimeout(() => {
        setVerbIdx((prev) => (prev + 1) % orderedVerbs.length);
        setVerbFading(false);
      }, VERB_FADE_MS);
    }, VERB_ROTATE_MS);
    return () => {
      window.clearInterval(intervalId);
      window.clearTimeout(fadeTimeoutId);
    };
  }, [orderedVerbs]);

  // Keep latest tool activity synced for the animation loop and trigger static redraws.
  useEffect(() => {
    toolCallsRef.current = toolCalls;
    redrawRef.current?.();
  }, [toolCalls]);

  const activeVerb = orderedVerbs[verbIdx] ?? SURVEY_VERBS[0];

  useEffect(() => {
    const wrap = wrapRef.current;
    const canvas = canvasRef.current;
    if (!wrap || !canvas) return;
    const ctx = canvas.getContext("2d");
    if (!ctx) return;

    const seedKey = seed?.trim() || "topo-default";
    const seedHash = hashString(seedKey);
    const field = buildTerrainField(seedKey);

    let width = 0;
    let height = 0;
    let dpr = 1;
    let geometry: ContourGeometry | null = null;
    let colors = readThemeColors(wrap);

    const markTimings = new Map<string, MarkTiming>();
    let hydratedMarks = false;
    const crossingYs: number[] = [];

    const syncMarkTimings = (nowSec: number) => {
      const calls = toolCallsRef.current;
      const liveIds = new Set<string>();
      for (const call of calls) {
        liveIds.add(call.id);
        const existing = markTimings.get(call.id);
        if (!existing) {
          // Pre-existing completed calls on mount settle immediately without re-pulsing.
          if (!hydratedMarks && !call.running) {
            markTimings.set(call.id, { firstSeen: -10, completedAt: -10 });
          } else {
            markTimings.set(call.id, {
              firstSeen: nowSec,
              completedAt: call.running ? null : nowSec,
            });
          }
        } else if (!call.running && existing.completedAt === null) {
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
      geometry = buildContourGeometry(field, width, height);
    };

    const drawSurveyStations = (scanX: number, nowSec: number) => {
      const calls = toolCallsRef.current;
      if (calls.length === 0) return;

      // Determine visible subset: all running calls + most recent completed calls.
      let completedCount = 0;
      for (const call of calls) {
        if (!call.running) completedCount++;
      }
      const skipCompleted = Math.max(0, completedCount - MAX_VISIBLE_COMPLETED);
      let seenCompleted = 0;

      ctx.lineCap = "round";
      ctx.lineJoin = "round";

      for (let i = 0; i < calls.length; i++) {
        const call = calls[i];
        let completedRank = 0;
        if (!call.running) {
          if (seenCompleted < skipCompleted) {
            seenCompleted++;
            continue;
          }
          completedRank = seenCompleted - skipCompleted;
          seenCompleted++;
        }

        const timing = markTimings.get(call.id);
        const pos = stationPosition(i, seedHash, width, height);

        // Boost visibility crisply as the vertical transit hairline crosses the station.
        const scanDist = Math.abs(pos.x - scanX);
        const scanHighlight =
          scanDist < 30 ? Math.exp(-(scanDist * scanDist) / (2 * 11 * 11)) : 0;

        if (call.running) {
          const age = timing ? Math.max(0, nowSec - timing.firstSeen) : 1;

          // Crisp one-shot triangular lock-in ripple when a tool call starts.
          if (age < 0.65) {
            const t = age / 0.65;
            const eased = 1 - (1 - t) * (1 - t);
            traceTriangle(ctx, pos.x, pos.y, 3.8 + eased * 8.5);
            ctx.strokeStyle = colors.viridianStrong;
            ctx.lineWidth = 1;
            ctx.globalAlpha = (1 - t) * 0.55;
            ctx.stroke();
          }

          // Active triangulation station (bright breathing triangle).
          const breath = 0.76 + 0.24 * Math.sin(nowSec * 2.8 + i * 1.1);
          const alpha = Math.min(1, breath * 0.94 + scanHighlight * 0.12);

          traceTriangle(ctx, pos.x, pos.y, 3.6);
          ctx.fillStyle = colors.surfaceRecess;
          ctx.globalAlpha = 0.75;
          ctx.fill();
          ctx.strokeStyle = colors.viridianStrong;
          ctx.lineWidth = 1.25;
          ctx.globalAlpha = alpha;
          ctx.stroke();
        } else {
          // Completed call: settles into a quiet triangle (or amber × on error).
          const visibleTotal = Math.min(completedCount, MAX_VISIBLE_COMPLETED);
          const recency =
            visibleTotal <= 1 ? 1 : completedRank / (visibleTotal - 1);
          const doneAge =
            timing && timing.completedAt !== null
              ? Math.max(0, nowSec - timing.completedAt)
              : 10;
          const settleBoost = doneAge < 0.4 ? (1 - doneAge / 0.4) * 0.32 : 0;

          const baseAlpha = 0.28 + recency * 0.42;
          const alpha = Math.min(
            0.96,
            baseAlpha + scanHighlight * 0.45 + settleBoost,
          );

          if (call.isError) {
            const arm = 2.6;
            ctx.beginPath();
            ctx.moveTo(pos.x - arm, pos.y - arm);
            ctx.lineTo(pos.x + arm, pos.y + arm);
            ctx.moveTo(pos.x + arm, pos.y - arm);
            ctx.lineTo(pos.x - arm, pos.y + arm);
            ctx.strokeStyle = colors.amber;
            ctx.lineWidth = 1.3;
            ctx.globalAlpha = Math.min(0.95, alpha + 0.14);
            ctx.stroke();
          } else {
            traceTriangle(ctx, pos.x, pos.y, 3.1);
            ctx.fillStyle = colors.surfaceRecess;
            ctx.globalAlpha = 0.7;
            ctx.fill();
            ctx.strokeStyle =
              scanHighlight > 0.35 ? colors.viridianStrong : colors.viridian;
            ctx.lineWidth = 1.15;
            ctx.globalAlpha = alpha;
            ctx.stroke();
          }
        }
      }
    };

    const drawFrame = (scanX: number, nowSec: number) => {
      if (width <= 0 || height <= 0 || !geometry) return;
      syncMarkTimings(nowSec);

      ctx.save();
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
      ctx.clearRect(0, 0, width, height);

      // 1. Stationary pixel-snapped `+` survey registration grid.
      drawSurveyTicks(ctx, width, height, dpr, colors.tick, colors.isLight);

      // 2. Stationary engraved contours (smooth Path2D curves, zero zoom/pan).
      ctx.lineCap = "round";
      ctx.lineJoin = "round";
      ctx.strokeStyle = colors.contour;

      ctx.lineWidth = 0.9;
      ctx.globalAlpha = colors.isLight ? 0.24 : 0.19;
      ctx.stroke(geometry.minorPath);

      ctx.lineWidth = 1.35;
      ctx.globalAlpha = colors.isLight ? 0.48 : 0.42;
      ctx.stroke(geometry.indexPath);

      // 3. Optical Viridian transit illumination band gliding left-to-right.
      const edgeFade = Math.min(
        1,
        Math.max(0, Math.min(scanX + 8, width - scanX + 8) / 24),
      );
      if (edgeFade > 0.01) {
        const trailW = 60;
        const leadW = 10;
        const bandLeft = scanX - trailW;
        const bandRight = scanX + leadW;

        // Whisper-thin optical slit wash behind the hairline.
        const washGrad = ctx.createLinearGradient(scanX - 38, 0, scanX + 2, 0);
        washGrad.addColorStop(0, rgba(colors.viridianRgb, 0));
        washGrad.addColorStop(
          0.92,
          rgba(colors.viridianRgb, (colors.isLight ? 0.065 : 0.075) * edgeFade),
        );
        washGrad.addColorStop(1, rgba(colors.viridianRgb, 0));
        ctx.fillStyle = washGrad;
        ctx.globalAlpha = 1;
        ctx.fillRect(
          Math.max(0, scanX - 38),
          0,
          Math.min(width, scanX + 2) - Math.max(0, scanX - 38),
          height,
        );

        // Viridian ink emphasis clipped narrowly around the transit hairline.
        ctx.save();
        ctx.beginPath();
        ctx.rect(
          Math.max(0, bandLeft),
          0,
          Math.min(width, bandRight) - Math.max(0, bandLeft),
          height,
        );
        ctx.clip();

        const minorGrad = ctx.createLinearGradient(bandLeft, 0, bandRight, 0);
        minorGrad.addColorStop(0, rgba(colors.viridianRgb, 0));
        minorGrad.addColorStop(
          0.74,
          rgba(colors.viridianRgb, (colors.isLight ? 0.2 : 0.22) * edgeFade),
        );
        minorGrad.addColorStop(
          0.86,
          rgba(
            colors.viridianStrongRgb,
            (colors.isLight ? 0.42 : 0.46) * edgeFade,
          ),
        );
        minorGrad.addColorStop(1, rgba(colors.viridianRgb, 0));
        ctx.strokeStyle = minorGrad;
        ctx.lineWidth = 1;
        ctx.globalAlpha = 1;
        ctx.stroke(geometry.minorPath);

        const indexGrad = ctx.createLinearGradient(bandLeft, 0, bandRight, 0);
        indexGrad.addColorStop(0, rgba(colors.viridianRgb, 0));
        indexGrad.addColorStop(
          0.72,
          rgba(colors.viridianRgb, (colors.isLight ? 0.36 : 0.38) * edgeFade),
        );
        indexGrad.addColorStop(
          0.86,
          rgba(
            colors.viridianStrongRgb,
            (colors.isLight ? 0.78 : 0.82) * edgeFade,
          ),
        );
        indexGrad.addColorStop(1, rgba(colors.viridianRgb, 0));
        ctx.strokeStyle = indexGrad;
        ctx.lineWidth = 1.5;
        ctx.globalAlpha = 1;
        ctx.stroke(geometry.indexPath);

        ctx.restore();

        // Crisp 1px vertical transit hairline + top/bottom vernier rail ticks.
        const hx = dpr >= 2 ? snapLine(scanX, 1, dpr) : scanX;
        ctx.beginPath();
        ctx.moveTo(hx, 0);
        ctx.lineTo(hx, height);
        ctx.strokeStyle = colors.viridian;
        ctx.lineWidth = 1;
        ctx.globalAlpha = (colors.isLight ? 0.48 : 0.56) * edgeFade;
        ctx.stroke();

        ctx.beginPath();
        ctx.moveTo(hx, 0);
        ctx.lineTo(hx, 4);
        ctx.moveTo(hx, height - 4);
        ctx.lineTo(hx, height);
        ctx.strokeStyle = colors.viridianStrong;
        ctx.lineWidth = 1.5;
        ctx.globalAlpha = 0.88 * edgeFade;
        ctx.stroke();

        // Crisp micro-dots where the hairline intersects index contours.
        sampleIndexCrossings(field, scanX, width, height, crossingYs);
        for (let i = 0; i < crossingYs.length; i++) {
          const cy = crossingYs[i];
          ctx.beginPath();
          ctx.arc(hx, cy, 2.4, 0, Math.PI * 2);
          ctx.fillStyle = colors.surfaceRecess;
          ctx.globalAlpha = 0.82 * edgeFade;
          ctx.fill();

          ctx.beginPath();
          ctx.arc(hx, cy, 1.55, 0, Math.PI * 2);
          ctx.fillStyle = colors.viridianStrong;
          ctx.globalAlpha = 0.92 * edgeFade;
          ctx.fill();
        }
      }

      // 4. Parallel-native tool-call survey stations for the current turn.
      drawSurveyStations(scanX, nowSec);

      ctx.restore();
    };

    syncSize();

    const reducedMotion = window.matchMedia(
      "(prefers-reduced-motion: reduce)",
    ).matches;

    let rafId = 0;
    let elapsedSec = 0;
    let lastTimestamp: number | null = null;

    const computeScanX = (sec: number): number => {
      const margin = 16;
      const travel = width + margin * 2;
      const phase = (sec % TRANSIT_CYCLE_SECONDS) / TRANSIT_CYCLE_SECONDS;
      return -margin + phase * travel;
    };

    const drawStatic = () => {
      drawFrame(width * 0.38, elapsedSec);
    };

    redrawRef.current = reducedMotion ? drawStatic : null;

    const tick = (now: number) => {
      if (lastTimestamp !== null) {
        // Clamp dt so waking from a throttled background tab doesn't jump.
        const dt = Math.min(0.1, (now - lastTimestamp) / 1000);
        elapsedSec += dt;
      }
      lastTimestamp = now;
      drawFrame(computeScanX(elapsedSec), elapsedSec);
      rafId = window.requestAnimationFrame(tick);
    };

    const start = () => {
      if (reducedMotion) {
        drawStatic();
        return;
      }
      if (!rafId && !document.hidden) {
        lastTimestamp = null;
        rafId = window.requestAnimationFrame(tick);
      }
    };

    const stop = () => {
      if (rafId) {
        window.cancelAnimationFrame(rafId);
        rafId = 0;
      }
      lastTimestamp = null;
    };

    const onVisibilityChange = () => {
      if (document.hidden) {
        stop();
      } else {
        start();
      }
    };

    const resizeObserver = new ResizeObserver(() => {
      syncSize();
      if (reducedMotion) {
        drawStatic();
      }
    });
    resizeObserver.observe(wrap);

    const themeObserver = new MutationObserver(() => {
      colors = readThemeColors(wrap);
      if (reducedMotion) {
        drawStatic();
      }
    });
    themeObserver.observe(document.documentElement, {
      attributes: true,
      attributeFilter: ["data-theme", "class", "style"],
    });

    document.addEventListener("visibilitychange", onVisibilityChange);
    start();

    return () => {
      redrawRef.current = null;
      stop();
      resizeObserver.disconnect();
      themeObserver.disconnect();
      document.removeEventListener("visibilitychange", onVisibilityChange);
    };
  }, [seed]);

  return (
    <div
      ref={wrapRef}
      className={className}
      role="status"
      aria-label="Agent is working"
    >
      <canvas
        ref={canvasRef}
        style={{ width: "100%", height: "100%", display: "block" }}
      />
      <div className={styles.topoLegend} aria-hidden="true">
        <span
          className={
            verbFading
              ? `${styles.topoLegendVerb} ${styles.topoLegendVerbFading}`
              : styles.topoLegendVerb
          }
        >
          {activeVerb}…
        </span>
      </div>
    </div>
  );
};
