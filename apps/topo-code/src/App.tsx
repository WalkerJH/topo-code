import {
  type AgentEvent,
  AgentPane,
  activeTrailEntry,
  anchorCoordinate,
  anchorFromCoordinate,
  Button,
  buildFileLayout,
  buildFileStageItems,
  buildGroupDocument,
  buildGroupStageItems,
  CodeWorkspace,
  ConsolePane,
  type Coordinate,
  configureLanguagePacks,
  type DiffLspAction,
  DiffLspContext,
  EMPTY_TRAIL_STATE,
  EmptyState,
  ErrorBanner,
  FileJumpPlate,
  FileView,
  fetchAgentStates,
  fetchDelta,
  fetchFileLines,
  fetchHealth,
  fetchLanguagePacks,
  fetchSemanticStatus,
  fileJumpShortcutHint,
  formatFileLineLabel,
  GitActions,
  GroupView,
  type HealthStatus,
  ICON_SIZE,
  ImpactOutline,
  type LanguagePackInfo,
  type LspServerState,
  type LspTargetStatus,
  listRepoFiles,
  loadRepo,
  Modal,
  type OpenFileEntry,
  pickRepoFolder,
  pushTrailEntry,
  type RepoFileEntry,
  resolveFileStageIndex,
  resolveGroupStageIndex,
  type ScrollTarget,
  type Selection,
  type SemanticProgressEvent,
  SettingsModal,
  type SidebarMode,
  type SystemDelta,
  selectionForFileStageItem,
  selectionForGroupStageItem,
  sendAgentPrompt,
  stepTrailBack,
  stepTrailForward,
  stopAgent,
  subscribeServerEvents,
  symbolFile,
  type TaskAnchorFields,
  TaskCanvasLayer,
  TasksProvider,
  ToggleButton,
  type ToggleButtonOption,
  TrailBar,
  type TrailState,
  useOptionalTasks,
  type WorkspaceSurface,
} from "@topo-code/ui";
import {
  CircleAlert,
  Folder,
  Loader2,
  Map as MapIcon,
  Moon,
  Search,
  Settings,
  Sun,
} from "lucide-react";
import type React from "react";
import {
  useCallback,
  useDeferredValue,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import styles from "./App.module.css";
import appLogo from "./assets/logo.svg";

function repoBasename(repoKey: string): string {
  const trimmed = repoKey.replace(/[\\/]+$/, "");
  const idx = Math.max(trimmed.lastIndexOf("/"), trimmed.lastIndexOf("\\"));
  return idx >= 0 ? trimmed.slice(idx + 1) || repoKey : repoKey;
}

type Theme = "dark" | "light";

function readInitialTheme(): Theme {
  const attr = document.documentElement.dataset.theme;
  if (attr === "light" || attr === "dark") return attr;
  try {
    const stored = window.localStorage.getItem("topo-code-theme");
    if (stored === "light" || stored === "dark") return stored;
  } catch {
    // Ignore unavailable storage and fall back to the system preference.
  }
  if (
    typeof window.matchMedia === "function" &&
    window.matchMedia("(prefers-color-scheme: light)").matches
  ) {
    return "light";
  }
  return "dark";
}

const TASKS_PANE_STORAGE_KEY = "topo-code-tasks-pane-width";
const TASKS_PANE_MIN_W = 440;
// Cap the tasks pane at 60% of the workspace, leaving room for the main panel
// on standard laptop screens. Mirrored in App.module.css.
const TASKS_PANE_MAX_SHARE = 0.6;
const MAIN_PANEL_MIN_W = 360;

function tasksPaneMaxWidth(workspaceWidth?: number): number {
  const width =
    workspaceWidth != null && workspaceWidth > 0
      ? workspaceWidth
      : window.innerWidth;
  const byShare = width * TASKS_PANE_MAX_SHARE;
  const byMainPanel = width - MAIN_PANEL_MIN_W;
  return Math.round(Math.max(TASKS_PANE_MIN_W, Math.min(byShare, byMainPanel)));
}

function clampTasksPaneWidth(width: number, workspaceWidth?: number): number {
  const max = tasksPaneMaxWidth(workspaceWidth);
  return Math.round(Math.min(max, Math.max(TASKS_PANE_MIN_W, width)));
}

function readInitialTasksPaneWidth(): number | null {
  try {
    const stored = window.localStorage.getItem(TASKS_PANE_STORAGE_KEY);
    if (stored == null) return null;
    const parsed = Number(stored);
    if (!Number.isFinite(parsed)) return null;
    return clampTasksPaneWidth(parsed);
  } catch {
    return null;
  }
}

function persistTasksPaneWidth(width: number | null) {
  try {
    if (width === null) {
      window.localStorage.removeItem(TASKS_PANE_STORAGE_KEY);
    } else {
      window.localStorage.setItem(TASKS_PANE_STORAGE_KEY, String(width));
    }
  } catch {
    // Ignore unavailable storage; the width still applies in-memory.
  }
}

function buildSymbolCoordinate(
  delta: SystemDelta | null,
  symbolId: string,
  surface: WorkspaceSurface,
  changesMode: SidebarMode,
): Coordinate {
  const sym = delta?.symbols.find((s) => s.id === symbolId);
  if (!sym) {
    return {
      kind: "symbol",
      id: symbolId,
      label: symbolId,
      surface,
      changesMode,
    };
  }
  const file = symbolFile(sym) || undefined;
  const line = (sym.after_span ?? sym.before_span)?.start_line;
  const shortName =
    sym.qualified_name.split("::").pop()?.split(".").pop() ??
    sym.qualified_name;
  const label = file ? formatFileLineLabel(file, line) : shortName;
  return {
    kind: "symbol",
    id: symbolId,
    label,
    file,
    line,
    surface,
    changesMode,
  };
}

function buildGroupCoordinate(
  delta: SystemDelta | null,
  groupId: string,
): Coordinate {
  const idx =
    delta?.groups
      .filter((g) => g.category === "boundary" || g.category === "logic")
      .filter((g) => g.symbol_ids.length >= 2)
      .findIndex((g) => g.id === groupId) ?? -1;
  const label =
    idx >= 0 ? `Group ${String(idx + 1).padStart(2, "0")}` : groupId;
  return { kind: "group", id: groupId, label, surface: "changes" };
}

function isEditableTarget(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) return false;
  if (target.isContentEditable) return true;
  const tag = target.tagName;
  return tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT";
}

interface SurfaceSwitchProps {
  surface: WorkspaceSurface;
  onChange: (surface: WorkspaceSurface) => void;
}

const SURFACE_OPTIONS = [
  { value: "changes", label: "Changes", title: "View structural changes" },
  { value: "code", label: "Files", title: "View and edit files" },
] as const;

const SurfaceSwitch: React.FC<SurfaceSwitchProps> = ({ surface, onChange }) => (
  <ToggleButton
    variant="primary"
    options={SURFACE_OPTIONS}
    value={surface}
    onChange={onChange}
    aria-label="Main view"
  />
);

interface ThemeToggleProps {
  theme: Theme;
  onChange: (theme: Theme) => void;
}

const THEME_OPTIONS = [
  {
    value: "light",
    label: "Light",
    icon: <Sun size={ICON_SIZE.sm} aria-hidden="true" />,
    title: "Switch to light theme",
  },
  {
    value: "dark",
    label: "Dark",
    icon: <Moon size={ICON_SIZE.sm} aria-hidden="true" />,
    title: "Switch to dark theme",
  },
] as const;

const ThemeToggle: React.FC<ThemeToggleProps> = ({ theme, onChange }) => (
  <ToggleButton
    variant="secondary"
    options={THEME_OPTIONS}
    value={theme}
    onChange={onChange}
    aria-label="Color theme"
  />
);

interface RepoPickerProps {
  repo: string;
  loading: boolean;
  onApply: (nextRepo: string) => void;
  onError: (message: string) => void;
}

const RepoPicker: React.FC<RepoPickerProps> = ({
  repo,
  loading,
  onApply,
  onError,
}) => {
  const [picking, setPicking] = useState(false);

  const handlePick = async () => {
    if (loading || picking) return;
    setPicking(true);
    try {
      const picked = await pickRepoFolder(repo);
      if (picked) {
        onApply(picked);
      }
    } catch (e) {
      // Not a git repo (or picker unavailable): show the error and do nothing.
      onError(e instanceof Error ? e.message : String(e));
    } finally {
      setPicking(false);
    }
  };

  return (
    <div className={styles.repoPicker}>
      <Button
        className={styles.repoPickerButton}
        onClick={() => void handlePick()}
        disabled={loading || picking}
        title="Click to choose another folder"
      >
        {picking ? (
          <Loader2
            size={ICON_SIZE.sm}
            className={styles.repoPickerSpinner}
            aria-hidden="true"
          />
        ) : (
          <Folder size={ICON_SIZE.sm} aria-hidden="true" />
        )}
        <span className={styles.repoPickerLabel}>
          {picking ? "Picking…" : repoBasename(repo)}
        </span>
      </Button>
    </div>
  );
};

interface WelcomeScreenProps {
  error: string | null;
  loading: boolean;
  theme: Theme;
  onThemeChange: (theme: Theme) => void;
  onChoose: (repoPath: string) => void;
  onError: (message: string) => void;
}

const WelcomeScreen: React.FC<WelcomeScreenProps> = ({
  error,
  loading,
  theme,
  onThemeChange,
  onChoose,
  onError,
}) => {
  const [picking, setPicking] = useState(false);

  const handleChoose = async () => {
    if (loading || picking) return;
    setPicking(true);
    try {
      const picked = await pickRepoFolder();
      if (picked) {
        onChoose(picked);
      }
    } catch (e) {
      onError(e instanceof Error ? e.message : String(e));
    } finally {
      setPicking(false);
    }
  };

  return (
    <div className={styles.app}>
      {error && <ErrorBanner variant="strip">{error}</ErrorBanner>}
      <div className={styles.welcomeTheme}>
        <ThemeToggle theme={theme} onChange={onThemeChange} />
      </div>
      <div className={styles.welcome}>
        <p className={styles.welcomeText}>
          Welcome to Topo Code. Choose a folder to continue.
        </p>
        <Button
          variant="primary"
          onClick={() => void handleChoose()}
          disabled={loading || picking}
        >
          {picking ? "Choosing…" : "Choose Folder"}
        </Button>
      </div>
    </div>
  );
};

function semanticPackLabel(packId?: string | null): string | null {
  if (!packId) return null;
  switch (packId.toLowerCase()) {
    case "typescript":
      return "TypeScript";
    case "rust":
      return "Rust";
    case "go":
      return "Go";
    default:
      return packId.charAt(0).toUpperCase() + packId.slice(1);
  }
}

type StatusState = "idle" | "loading" | "ready" | "error";

interface CodeMapStatusState {
  status: StatusState;
  done: number;
  total: number;
  elapsedMs: number;
  error?: string | null;
}

interface LspStatusItem {
  packId: string;
  label: string;
  status: StatusState;
  title: string;
}

const INITIAL_CODE_MAP_STATE: CodeMapStatusState = {
  status: "loading",
  done: 0,
  total: 0,
  elapsedMs: 0,
  error: null,
};

function lspTargetKey(packId: string, root: string): string {
  return `${packId}\u0000${root}`;
}

function codeMapStateFromHealth(health: HealthStatus): CodeMapStatusState {
  const warmup = health.warmup;
  const done = warmup?.done ?? 0;
  const total = warmup?.total ?? 0;
  const elapsedMs = warmup?.elapsed_ms ?? 0;
  if (health.phase === "error" || health.error) {
    return {
      status: "error",
      done,
      total,
      elapsedMs,
      error: health.error ?? null,
    };
  }
  if (health.ready) {
    return { status: "ready", done, total, elapsedMs };
  }
  return { status: "loading", done, total, elapsedMs };
}

function lspStatusTitle(
  label: string,
  status: StatusState,
  active: LspTargetStatus[],
  errors: LspTargetStatus[],
  loading: LspTargetStatus[],
): string {
  const rootLabels = (targets: LspTargetStatus[]) =>
    targets.map((target) => target.root).filter((root) => root && root !== ".");
  if (status === "error") {
    const failed = errors.find((target) => target.error || target.message);
    const detail = failed?.error ?? failed?.message;
    return detail
      ? `${label} language server error: ${detail}`
      : `${label} language server error`;
  }
  if (status === "loading") {
    const indexing = loading.some((target) => target.state === "indexing");
    const roots = rootLabels(loading);
    const where = roots.length > 0 ? ` in ${roots.join(", ")}` : "";
    const progressTarget = loading.find(
      (target) =>
        target.progress?.title || target.progress?.message || target.message,
    );
    const progressText =
      progressTarget?.progress?.title ??
      progressTarget?.progress?.message ??
      progressTarget?.message;
    const percentage = loading.find(
      (target) => typeof target.progress?.percentage === "number",
    )?.progress?.percentage;
    const parts = [
      `${indexing ? "Indexing" : "Starting"} ${label}${where}`,
      progressText,
      typeof percentage === "number" ? `${percentage}%` : null,
    ].filter(Boolean);
    return parts.join("\n");
  }
  if (status === "idle") {
    const roots = rootLabels(active);
    const where = roots.length > 0 ? ` (${roots.join(", ")})` : "";
    return `${label} language server idle - will index on first use${where}`;
  }
  const roots = rootLabels(active);
  const where = roots.length > 0 ? ` (${roots.join(", ")})` : "";
  return `${label} language server ready${where}`;
}

function buildLspStatusItems(
  packs: LanguagePackInfo[],
  targets: Record<string, LspTargetStatus>,
): LspStatusItem[] {
  const targetsByPack = new Map<string, LspTargetStatus[]>();
  for (const target of Object.values(targets)) {
    const list = targetsByPack.get(target.pack_id);
    if (list) {
      list.push(target);
    } else {
      targetsByPack.set(target.pack_id, [target]);
    }
  }

  const items: LspStatusItem[] = [];
  for (const pack of packs) {
    if (!pack.installed || pack.status !== "ready") continue;
    const packTargets = targetsByPack.get(pack.id);
    if (!packTargets) continue;
    const active = packTargets.filter((target) => target.state !== "stopped");
    if (active.length === 0) continue;

    const errors = active.filter((target) => target.state === "error");
    const loading = active.filter(
      (target) => target.state === "starting" || target.state === "indexing",
    );
    let status: StatusState;
    if (errors.length > 0) {
      status = "error";
    } else if (loading.length > 0) {
      status = "loading";
    } else if (active.some((target) => target.state === "ready")) {
      status = "ready";
    } else if (active.some((target) => target.state === "idle")) {
      status = "idle";
    } else {
      continue;
    }
    const label = semanticPackLabel(pack.id) ?? pack.name;
    items.push({
      packId: pack.id,
      label,
      status,
      title: lspStatusTitle(label, status, active, errors, loading),
    });
  }
  return items;
}

interface TopBarProps {
  repo: string;
  loading: boolean;
  settingsOpen: boolean;
  theme: Theme;
  onThemeChange: (theme: Theme) => void;
  onApplyRepo: (nextRepo: string) => void;
  onRepoError: (message: string) => void;
  onOpenSettings: () => void;
}

const TopBar: React.FC<TopBarProps> = ({
  repo,
  loading,
  settingsOpen,
  theme,
  onThemeChange,
  onApplyRepo,
  onRepoError,
  onOpenSettings,
}) => (
  <header className={styles.topbar}>
    <div className={styles.topbarLeft}>
      <img
        src={appLogo}
        alt="Topo Code"
        className={styles.logo}
        draggable={false}
      />
      <RepoPicker
        repo={repo}
        loading={loading}
        onApply={onApplyRepo}
        onError={onRepoError}
      />
    </div>
    <div className={styles.topbarRight}>
      <ThemeToggle theme={theme} onChange={onThemeChange} />
      <Button
        variant={settingsOpen ? "active" : "default"}
        onClick={onOpenSettings}
        title="Settings"
        aria-label="Open settings for Topo Code"
      >
        <Settings size={ICON_SIZE.sm} aria-hidden="true" />
        Settings
      </Button>
    </div>
  </header>
);

interface WorkspaceTopBarProps {
  surface: WorkspaceSurface;
  onSurfaceChange: (surface: WorkspaceSurface) => void;
  repo: string | null;
  hasUnsavedFiles: boolean;
  trail: TrailState;
  onTrailBack: () => void;
  onTrailForward: () => void;
  onOpenFileJump: () => void;
}

const WorkspaceTopBar: React.FC<WorkspaceTopBarProps> = ({
  surface,
  onSurfaceChange,
  repo,
  hasUnsavedFiles,
  trail,
  onTrailBack,
  onTrailForward,
  onOpenFileJump,
}) => (
  <header className={styles.paneTopBar}>
    <div className={styles.paneTopBarSidebar}>
      <SurfaceSwitch surface={surface} onChange={onSurfaceChange} />
    </div>
    <div className={styles.paneTopBarMain}>
      <div className={styles.paneTopBarLeft}>
        {surface === "code" && (
          <>
            <TrailBar
              trail={trail}
              onBack={onTrailBack}
              onForward={onTrailForward}
            />
            <div className={styles.paneTopBarActions}>
              <Button
                size="xs"
                variant="ghost"
                className={styles.jumpButton}
                onClick={onOpenFileJump}
                title="Jump to file (Ctrl/Cmd+P)"
              >
                <Search size={ICON_SIZE.xs} aria-hidden="true" />
                Jump
                <kbd className={styles.keyHint}>{fileJumpShortcutHint()}</kbd>
              </Button>
            </div>
          </>
        )}
      </div>
      <div className={styles.paneTopBarRight}>
        <GitActions
          key={`${repo ?? ""}:${hasUnsavedFiles ? "unsaved" : "saved"}`}
          repo={repo}
          disabled={hasUnsavedFiles}
        />
      </div>
    </div>
  </header>
);

interface StatusBarProps {
  codeMap: CodeMapStatusState;
  lspItems: LspStatusItem[];
  onOpenSettings: () => void;
}

const StatusBar: React.FC<StatusBarProps> = ({
  codeMap,
  lspItems,
  onOpenSettings,
}) => {
  const secs = (codeMap.elapsedMs / 1000).toFixed(1);
  const pct =
    codeMap.total > 0
      ? Math.min(100, Math.round((codeMap.done / codeMap.total) * 100))
      : 0;
  const codeMapTitle =
    codeMap.status === "error"
      ? `Code Map indexing failed${codeMap.error ? `: ${codeMap.error}` : ""}`
      : codeMap.status === "ready"
        ? codeMap.total > 0
          ? `Code Map ready (${codeMap.total.toLocaleString()} files in ${secs}s)`
          : "Code Map ready"
        : codeMap.total > 0
          ? `Code Map: ${codeMap.done.toLocaleString()} / ${codeMap.total.toLocaleString()} files (${pct}%, ${secs}s)`
          : "Mapping repository…";

  return (
    <footer className={styles.statusbar}>
      <div className={styles.statusItems}>
        {lspItems.map((item) => (
          <button
            key={item.packId}
            type="button"
            className={`${styles.statusItem} ${styles.statusButton} ${item.status === "error" ? styles.statusError : ""}`}
            title={item.title}
            aria-label={item.title}
            onClick={onOpenSettings}
          >
            {item.status === "loading" && (
              <Loader2
                size={ICON_SIZE.xs}
                className={styles.statusSpinner}
                aria-hidden="true"
              />
            )}
            {item.status === "error" && (
              <CircleAlert size={ICON_SIZE.xs} aria-hidden="true" />
            )}
            <span>{item.label}</span>
          </button>
        ))}
        <span
          className={`${styles.statusItem} ${codeMap.status === "error" ? styles.statusError : ""}`}
          role="status"
          title={codeMapTitle}
          aria-label={codeMapTitle}
        >
          {codeMap.status === "loading" ? (
            <Loader2
              size={ICON_SIZE.md}
              className={styles.statusSpinner}
              aria-hidden="true"
            />
          ) : codeMap.status === "error" ? (
            <CircleAlert size={ICON_SIZE.md} aria-hidden="true" />
          ) : (
            <MapIcon size={ICON_SIZE.md} aria-hidden="true" />
          )}
        </span>
      </div>
    </footer>
  );
};

type LeftPaneMode = "tasks" | "console";

const LEFT_PANE_OPTIONS: ToggleButtonOption<LeftPaneMode>[] = [
  { value: "tasks", label: "Tasks", title: "Tasks" },
  { value: "console", label: "Console", title: "Console" },
];

const LeftPaneHeader: React.FC<{
  mode: LeftPaneMode;
  onModeChange: (mode: LeftPaneMode) => void;
}> = ({ mode, onModeChange }) => {
  const tasks = useOptionalTasks();
  const showOpenCount =
    mode === "tasks" && tasks !== null && tasks.mode === "open";
  return (
    <div className={styles.leftPaneHeader}>
      <ToggleButton
        variant="primary"
        aria-label="Left panel view"
        options={LEFT_PANE_OPTIONS}
        value={mode}
        onChange={onModeChange}
      />
      <div className={styles.leftPaneHeaderRight}>
        {showOpenCount && (
          <span className={styles.leftPaneHeaderCount}>
            {tasks.openTasks.length} open
          </span>
        )}
      </div>
    </div>
  );
};

function isInsideConsolePane(target: EventTarget | null): boolean {
  return (
    target instanceof Element && target.closest("[data-console-pane]") !== null
  );
}

export const App: React.FC = () => {
  const [repo, setRepo] = useState<string | null>(null);
  const [theme, setTheme] = useState<Theme>(readInitialTheme);
  const [leftPaneMode, setLeftPaneMode] = useState<LeftPaneMode>("tasks");
  const [surface, setSurface] = useState<WorkspaceSurface>("changes");
  const [activeCodeFile, setActiveCodeFile] = useState<string | null>(null);
  const [openFiles, setOpenFiles] = useState<OpenFileEntry[]>([]);
  const [fileJumpOpen, setFileJumpOpen] = useState(false);
  const [fileJumpFiles, setFileJumpFiles] = useState<RepoFileEntry[]>([]);
  const [fileJumpTruncated, setFileJumpTruncated] = useState(false);
  const [fileJumpLoading, setFileJumpLoading] = useState(false);
  const [fileJumpError, setFileJumpError] = useState<string | null>(null);
  const [fileJumpSeq, setFileJumpSeq] = useState(0);
  const [trail, setTrail] = useState<TrailState>(EMPTY_TRAIL_STATE);
  const [booting, setBooting] = useState(true);
  const [delta, setDelta] = useState<SystemDelta | null>(null);
  const [mode, setMode] = useState<SidebarMode>("group");
  const deferredMode = useDeferredValue(mode);
  const [hasVisitedFileView, setHasVisitedFileView] = useState(false);
  const [selection, setSelection] = useState<Selection>(null);
  const [scrollTargets, setScrollTargets] = useState<
    Record<SidebarMode, ScrollTarget | null>
  >({
    group: null,
    file: null,
  });
  const scrollSeqRef = useRef(0);
  const [loading, setLoading] = useState(false);
  const [snapshotReady, setSnapshotReady] = useState(false);
  const [pendingSwitchRepo, setPendingSwitchRepo] = useState<string | null>(
    null,
  );
  const [codeMapState, setCodeMapState] = useState<CodeMapStatusState>(
    INITIAL_CODE_MAP_STATE,
  );
  const [lspTargets, setLspTargets] = useState<Record<string, LspTargetStatus>>(
    {},
  );
  const lspEventSeqRef = useRef(0);
  const lspTargetEventSeqRef = useRef<Record<string, number>>({});
  const [error, setError] = useState<string | null>(null);
  const [viewEpoch, setViewEpoch] = useState(0);
  const [tasksPaneWidth, setTasksPaneWidth] = useState<number | null>(
    readInitialTasksPaneWidth,
  );
  const [resizingTasksPane, setResizingTasksPane] = useState(false);
  const [workspaceWidthPx, setWorkspaceWidthPx] = useState<number | null>(null);
  const workspaceRef = useRef<HTMLDivElement | null>(null);
  const mainPanelRef = useRef<HTMLDivElement | null>(null);
  const tasksPaneRef = useRef<HTMLElement | null>(null);
  const tasksResizeDragRef = useRef<{
    pointerId: number;
    startX: number;
    startWidth: number;
    workspaceWidth: number;
    lastWidth: number;
  } | null>(null);

  const [showSettingsModal, setShowSettingsModal] = useState(false);
  const openSettingsModal = useCallback(() => {
    setFileJumpOpen(false);
    setShowSettingsModal(true);
  }, []);
  const [settingsVersion, setSettingsVersion] = useState(0);
  const [semanticVersion, setSemanticVersion] = useState(0);
  const [languagePacks, setLanguagePacks] = useState<LanguagePackInfo[]>([]);
  const [packSetupOpen, setPackSetupOpen] = useState(false);
  const [packSetupPacks, setPackSetupPacks] = useState<LanguagePackInfo[]>([]);
  const [packSetupSelected, setPackSetupSelected] = useState<Set<string>>(
    new Set(),
  );
  const [packSetupSaving, setPackSetupSaving] = useState(false);
  const [packSetupError, setPackSetupError] = useState<string | null>(null);
  const agentEventListenersRef = useRef<Set<(ev: AgentEvent) => void>>(
    new Set(),
  );

  useEffect(() => {
    document.documentElement.dataset.theme = theme;
    try {
      window.localStorage.setItem("topo-code-theme", theme);
    } catch {
      // Ignore unavailable storage; the active theme still applies in-memory.
    }
  }, [theme]);

  // The tasks pane width is clamped by CSS (see App.module.css), so this only
  // tracks the measured workspace width for the resize handle's aria-valuemax.
  // A callback ref re-subscribes when the workspace remounts on repo switch.
  const handleWorkspaceRef = useCallback((el: HTMLDivElement | null) => {
    workspaceRef.current = el;
    if (!el) return;
    const syncWorkspaceWidth = () => {
      setWorkspaceWidthPx(el.getBoundingClientRect().width);
    };
    syncWorkspaceWidth();
    if (typeof ResizeObserver === "undefined") {
      window.addEventListener("resize", syncWorkspaceWidth);
      return () => {
        workspaceRef.current = null;
        window.removeEventListener("resize", syncWorkspaceWidth);
      };
    }
    const observer = new ResizeObserver(syncWorkspaceWidth);
    observer.observe(el);
    return () => {
      workspaceRef.current = null;
      observer.disconnect();
    };
  }, []);

  // Re-fetch language packs when settings change
  useEffect(() => {
    // settingsVersion is an explicit trigger, not read directly.
    void settingsVersion;
    let cancelled = false;
    (async () => {
      try {
        const res = await fetchLanguagePacks(repo || null);
        if (cancelled) return;
        setLanguagePacks(res.packs);
        if (res.needs_setup) {
          setFileJumpOpen(false);
          setPackSetupPacks(res.packs);
          setPackSetupOpen(true);
        }
      } catch {
        // Language servers are optional; ignore failures and keep syntax-only mode.
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [repo, settingsVersion]);

  const handleSavePackSetup = async () => {
    setPackSetupSaving(true);
    setPackSetupError(null);
    try {
      const res = await configureLanguagePacks(Array.from(packSetupSelected));
      setLanguagePacks(res.packs);
      setPackSetupOpen(false);
      setSemanticVersion((v) => v + 1);
    } catch (err) {
      setPackSetupError(err instanceof Error ? err.message : String(err));
    } finally {
      setPackSetupSaving(false);
    }
  };

  const subscribeAgentEvents = useCallback(
    (listener: (ev: AgentEvent) => void) => {
      agentEventListenersRef.current.add(listener);
      return () => {
        agentEventListenersRef.current.delete(listener);
      };
    },
    [],
  );

  const [codeFocusRequest, setCodeFocusRequest] = useState<{
    coordinate: Coordinate;
    seq: number;
  } | null>(null);
  const [neighborhoodRequest, setNeighborhoodRequest] = useState<{
    symbolId: string;
    seq: number;
  } | null>(null);
  const [codeLspRequest, setCodeLspRequest] = useState<{
    file: string;
    line: number;
    column: number;
    mode: "definitions" | "references";
    seq: number;
  } | null>(null);
  const codeFocusSeqRef = useRef(0);
  const neighborhoodSeqRef = useRef(0);
  const codeLspSeqRef = useRef(0);
  const lastCodeCursorRef = useRef<{ file: string; line: number } | null>(null);

  const nextSeq = useCallback(() => {
    scrollSeqRef.current += 1;
    return scrollSeqRef.current;
  }, []);

  if (deferredMode === "file" && !hasVisitedFileView) {
    setHasVisitedFileView(true);
  }

  const loadDelta = useCallback(async (targetRepo: string) => {
    setLoading(true);
    setError(null);
    setHasVisitedFileView(false);
    setScrollTargets({ group: null, file: null });
    setViewEpoch((s) => s + 1);
    try {
      const { delta: d } = await fetchDelta(targetRepo);
      setDelta(d);
      const firstChanged = d.symbols.find((n) => n.role === "changed");
      if (firstChanged) {
        setSelection({ type: "symbol", id: firstChanged.id });
        setTrail(
          pushTrailEntry(
            EMPTY_TRAIL_STATE,
            buildSymbolCoordinate(d, firstChanged.id, "changes", "group"),
          ),
        );
      } else if (d.files.length > 0) {
        const firstFile = d.files[0].file;
        setSelection({ type: "file", file: firstFile });
        setTrail(
          pushTrailEntry(EMPTY_TRAIL_STATE, {
            kind: "file",
            file: firstFile,
            label: formatFileLineLabel(firstFile),
            surface: "changes",
            changesMode: "file",
          }),
        );
      } else {
        setSelection(null);
        setTrail(EMPTY_TRAIL_STATE);
      }
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setLoading(false);
    }
  }, []);

  const refreshInFlightRef = useRef(false);
  const refreshPendingRef = useRef<{ repo: string } | null>(null);
  const refreshDebounceRef = useRef<number | null>(null);
  const refreshMaxWaitRef = useRef<number | null>(null);

  const refreshDelta = useCallback(async (targetRepo: string) => {
    if (refreshInFlightRef.current) {
      refreshPendingRef.current = { repo: targetRepo };
      return;
    }
    refreshInFlightRef.current = true;
    try {
      const { delta: d } = await fetchDelta(targetRepo);
      setDelta(d);
      setError(null);
      setSelection((prev) => {
        if (
          prev?.type === "symbol" &&
          d.symbols.some((n) => n.id === prev.id)
        ) {
          return prev;
        }
        if (prev?.type === "group" && d.groups.some((g) => g.id === prev.id)) {
          return prev;
        }
        if (prev?.type === "section") {
          return prev;
        }
        if (
          prev?.type === "file_section" &&
          d.symbols.some((n) => symbolFile(n) === prev.file)
        ) {
          return prev;
        }
        if (
          prev?.type === "file" &&
          d.files.some((u) => u.file === prev.file)
        ) {
          return prev;
        }
        const firstChanged = d.symbols.find((n) => n.role === "changed");
        if (firstChanged) return { type: "symbol", id: firstChanged.id };
        if (d.files.length > 0) {
          return { type: "file", file: d.files[0].file };
        }
        return null;
      });
    } catch {
      // Keep existing view on transient background refresh errors (e.g. mid-save).
    } finally {
      refreshInFlightRef.current = false;
      const pending = refreshPendingRef.current;
      if (pending) {
        refreshPendingRef.current = null;
        void refreshDelta(pending.repo);
      }
    }
  }, []);

  const scheduleRefreshDelta = useCallback(
    (targetRepo: string) => {
      if (refreshDebounceRef.current !== null) {
        window.clearTimeout(refreshDebounceRef.current);
      }
      if (refreshMaxWaitRef.current === null) {
        refreshMaxWaitRef.current = window.setTimeout(() => {
          refreshMaxWaitRef.current = null;
          if (refreshDebounceRef.current !== null) {
            window.clearTimeout(refreshDebounceRef.current);
            refreshDebounceRef.current = null;
          }
          void refreshDelta(targetRepo);
        }, 600);
      }
      refreshDebounceRef.current = window.setTimeout(() => {
        refreshDebounceRef.current = null;
        if (refreshMaxWaitRef.current !== null) {
          window.clearTimeout(refreshMaxWaitRef.current);
          refreshMaxWaitRef.current = null;
        }
        void refreshDelta(targetRepo);
      }, 150);
    },
    [refreshDelta],
  );

  useEffect(() => {
    let cancelled = false;
    (async () => {
      try {
        let h = await fetchHealth();
        const initialRepo = h.repo ?? null;
        if (cancelled || !initialRepo) return;
        setRepo(initialRepo);
        setCodeMapState(codeMapStateFromHealth(h));
        while (!cancelled && h.ready === false && h.phase !== "error") {
          await new Promise((resolve) => window.setTimeout(resolve, 100));
          h = await fetchHealth();
          if (!cancelled) setCodeMapState(codeMapStateFromHealth(h));
        }
        if (!cancelled) {
          if (h.phase === "error") {
            setError(h.error ?? "Snapshot warmup failed");
            setSnapshotReady(false);
          } else {
            setSnapshotReady(true);
            await loadDelta(initialRepo);
          }
        }
      } catch (e) {
        if (!cancelled) {
          setError(e instanceof Error ? e.message : String(e));
        }
      } finally {
        if (!cancelled) {
          setBooting(false);
        }
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [loadDelta]);

  useEffect(() => {
    if (!repo) return;
    lspEventSeqRef.current = 0;
    lspTargetEventSeqRef.current = {};
    const unsubscribe = subscribeServerEvents(
      () => {
        scheduleRefreshDelta(repo);
      },
      (ev) => {
        for (const listener of agentEventListenersRef.current) {
          listener(ev);
        }
      },
      (prog) => {
        if (prog.repo && prog.repo !== repo) return;
        if (prog.phase === "error") {
          setCodeMapState({
            status: "error",
            done: prog.done,
            total: prog.total,
            elapsedMs: prog.elapsed_ms,
            error: null,
          });
        } else if (prog.finished) {
          setCodeMapState({
            status: "ready",
            done: prog.done,
            total: prog.total,
            elapsedMs: prog.elapsed_ms,
          });
        } else {
          setCodeMapState({
            status: "loading",
            done: prog.done,
            total: prog.total,
            elapsedMs: prog.elapsed_ms,
          });
        }
      },
      (prog: SemanticProgressEvent) => {
        const packId = prog.pack_id;
        if (!packId) return;
        if (prog.repo && prog.repo !== repo) return;
        const root = prog.root ?? ".";
        const state = prog.state ?? (prog.phase as LspServerState | undefined);
        if (!state) return;
        const key = lspTargetKey(packId, root);
        lspEventSeqRef.current += 1;
        const seq = lspEventSeqRef.current;
        lspTargetEventSeqRef.current[key] = seq;
        setLspTargets((prev) => {
          const previous = prev[key];
          return {
            ...prev,
            [key]: {
              pack_id: packId,
              root,
              state,
              phase: state,
              error: prog.error ?? null,
              message: prog.message ?? null,
              progress: prog.progress ?? null,
              pid: previous?.pid ?? null,
              restart_count: previous?.restart_count ?? 0,
            },
          };
        });
      },
    );
    return () => {
      unsubscribe();
      if (refreshDebounceRef.current !== null) {
        window.clearTimeout(refreshDebounceRef.current);
        refreshDebounceRef.current = null;
      }
      if (refreshMaxWaitRef.current !== null) {
        window.clearTimeout(refreshMaxWaitRef.current);
        refreshMaxWaitRef.current = null;
      }
    };
  }, [repo, scheduleRefreshDelta]);

  // Re-fetch semantic status when settings or language packs change
  useEffect(() => {
    // settingsVersion and semanticVersion are explicit triggers, not read directly.
    void settingsVersion;
    void semanticVersion;
    if (!repo || !snapshotReady) return;
    let cancelled = false;
    const fetchStartedSeq = lspEventSeqRef.current;
    (async () => {
      try {
        const res = await fetchSemanticStatus(repo);
        if (cancelled) return;
        setLspTargets((prev) => {
          const next: Record<string, LspTargetStatus> = {};
          for (const target of res.targets) {
            const key = lspTargetKey(target.pack_id, target.root);
            const eventSeq = lspTargetEventSeqRef.current[key] ?? 0;
            next[key] =
              eventSeq > fetchStartedSeq && prev[key] ? prev[key] : target;
          }
          for (const [key, target] of Object.entries(prev)) {
            if (
              !(key in next) &&
              (lspTargetEventSeqRef.current[key] ?? 0) > fetchStartedSeq
            ) {
              next[key] = target;
            }
          }
          return next;
        });
      } catch {
        // Semantic status is optional; keep syntax-only fallback.
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [repo, snapshotReady, settingsVersion, semanticVersion]);

  useEffect(() => {
    if (!repo) return;
    const handleKeyDown = (event: KeyboardEvent) => {
      if (surface !== "code") return;
      if (isInsideConsolePane(event.target)) return;
      if (!(event.metaKey || event.ctrlKey) || event.altKey || event.shiftKey) {
        return;
      }
      if (event.key.toLowerCase() !== "p") return;
      if (showSettingsModal || pendingSwitchRepo || packSetupOpen) return;
      event.preventDefault();
      setFileJumpOpen(true);
    };
    window.addEventListener("keydown", handleKeyDown);
    return () => window.removeEventListener("keydown", handleKeyDown);
  }, [repo, surface, showSettingsModal, pendingSwitchRepo, packSetupOpen]);

  useEffect(() => {
    // delta and fileJumpSeq are explicit triggers to refresh the list/retry.
    void delta;
    void fileJumpSeq;
    if (!fileJumpOpen || !repo || surface !== "code") return;
    let cancelled = false;
    const controller = new AbortController();
    setFileJumpLoading(true);
    setFileJumpError(null);
    listRepoFiles(repo, controller.signal)
      .then((res) => {
        if (cancelled) return;
        setFileJumpFiles(res.files);
        setFileJumpTruncated(res.truncated);
        setFileJumpError(null);
      })
      .catch((err) => {
        if (cancelled) return;
        setFileJumpError(err instanceof Error ? err.message : String(err));
      })
      .finally(() => {
        if (!cancelled) setFileJumpLoading(false);
      });
    return () => {
      cancelled = true;
      controller.abort();
    };
  }, [fileJumpOpen, repo, delta, fileJumpSeq, surface]);

  const modeRef = useRef(mode);
  modeRef.current = mode;
  const surfaceRef = useRef(surface);
  surfaceRef.current = surface;
  const deltaRef = useRef(delta);
  deltaRef.current = delta;
  const trailRef = useRef(trail);
  trailRef.current = trail;

  const applyCoordinate = useCallback(
    (coord: Coordinate) => {
      if (coord.kind === "task") {
        return;
      }

      const nextSurface: WorkspaceSurface = coord.surface ?? "changes";
      if (nextSurface !== "code") {
        setFileJumpOpen(false);
      }
      setSurface(nextSurface);

      if (coord.kind === "symbol") {
        const targetMode = coord.changesMode ?? modeRef.current;
        if (nextSurface === "changes") {
          setMode(targetMode);
          if (targetMode === "file") setHasVisitedFileView(true);
        }
        setSelection({ type: "symbol", id: coord.id });
        const target: ScrollTarget = {
          type: "symbol",
          id: coord.id,
          seq: nextSeq(),
        };
        setScrollTargets((prev) => ({ ...prev, [targetMode]: target }));
      } else if (coord.kind === "group") {
        setMode("group");
        setSelection({ type: "group", id: coord.id });
        const target: ScrollTarget = {
          type: "group",
          groupId: coord.id,
          seq: nextSeq(),
        };
        setScrollTargets((prev) => ({ ...prev, group: target }));
      } else if (coord.kind === "section") {
        setMode("group");
        setSelection({ type: "section", section: coord.section });
        const target: ScrollTarget = { type: "top", seq: nextSeq() };
        setScrollTargets((prev) => ({ ...prev, group: target }));
      } else if (coord.kind === "file_section") {
        if (nextSurface === "changes") {
          setMode("file");
          setHasVisitedFileView(true);
        }
        setSelection({ type: "file_section", file: coord.file });
        const target: ScrollTarget = {
          type: "file_section",
          file: coord.file,
          seq: nextSeq(),
        };
        setScrollTargets((prev) => ({ ...prev, file: target }));
      } else if (coord.kind === "file") {
        const targetMode = coord.changesMode ?? "file";
        if (nextSurface === "changes") {
          setMode(targetMode);
          if (targetMode === "file") setHasVisitedFileView(true);
        }
        setSelection({ type: "file", file: coord.file });
        const target: ScrollTarget = {
          type: "file",
          file: coord.file,
          seq: nextSeq(),
        };
        setScrollTargets((prev) => ({ ...prev, [targetMode]: target }));
      } else if (coord.kind === "hunk") {
        if (coord.symbolId) {
          const targetMode = modeRef.current;
          setSelection({ type: "symbol", id: coord.symbolId });
          const target: ScrollTarget = {
            type: "symbol",
            id: coord.symbolId,
            seq: nextSeq(),
          };
          setScrollTargets((prev) => ({ ...prev, [targetMode]: target }));
        } else {
          if (nextSurface === "changes") {
            setMode("file");
            setHasVisitedFileView(true);
          }
          setSelection({ type: "file", file: coord.file });
          const target: ScrollTarget = {
            type: "file",
            file: coord.file,
            seq: nextSeq(),
          };
          setScrollTargets((prev) => ({ ...prev, file: target }));
        }
      }

      if (nextSurface === "code") {
        codeFocusSeqRef.current += 1;
        setCodeFocusRequest({
          coordinate: coord,
          seq: codeFocusSeqRef.current,
        });
      }
    },
    [nextSeq],
  );

  const navigateToCoordinate = useCallback(
    (coord: Coordinate, options?: { record?: boolean }) => {
      applyCoordinate(coord);
      if (options?.record !== false) {
        setTrail((prev) => pushTrailEntry(prev, coord));
      }
    },
    [applyCoordinate],
  );

  const selectionRef = useRef(selection);
  selectionRef.current = selection;

  const handleSelect = useCallback(
    (sel: Selection) => {
      if (!sel) {
        setSelection(null);
        return;
      }
      const activeSurface = surfaceRef.current;
      const activeDelta = deltaRef.current;
      const currentMode = modeRef.current;
      if (sel.type === "symbol") {
        navigateToCoordinate(
          buildSymbolCoordinate(
            activeDelta,
            sel.id,
            activeSurface,
            currentMode,
          ),
        );
      } else if (sel.type === "group") {
        navigateToCoordinate(buildGroupCoordinate(activeDelta, sel.id));
      } else if (sel.type === "section") {
        const label =
          sel.section === "shared"
            ? "Shared"
            : sel.section === "ungrouped"
              ? "Ungrouped"
              : "Cosmetic";
        navigateToCoordinate({
          kind: "section",
          section: sel.section,
          label,
          surface: "changes",
        });
      } else if (sel.type === "file_section") {
        navigateToCoordinate({
          kind: "file_section",
          file: sel.file,
          label: formatFileLineLabel(sel.file),
          surface: "changes",
        });
      } else if (sel.type === "file") {
        navigateToCoordinate({
          kind: "file",
          file: sel.file,
          label: formatFileLineLabel(sel.file),
          surface: activeSurface,
          changesMode: currentMode,
        });
      }
    },
    [navigateToCoordinate],
  );

  const handleJumpToSymbol = useCallback(
    (symbolId: string) => {
      navigateToCoordinate(
        buildSymbolCoordinate(
          deltaRef.current,
          symbolId,
          surfaceRef.current,
          modeRef.current,
        ),
      );
    },
    [navigateToCoordinate],
  );

  const handleTrailBack = useCallback(() => {
    if (surfaceRef.current !== "code") return;
    const result = stepTrailBack(trailRef.current);
    if (!result.entry) return;
    setTrail(result.state);
    applyCoordinate(result.entry.coordinate);
  }, [applyCoordinate]);

  const handleTrailForward = useCallback(() => {
    if (surfaceRef.current !== "code") return;
    const result = stepTrailForward(trailRef.current);
    if (!result.entry) return;
    setTrail(result.state);
    applyCoordinate(result.entry.coordinate);
  }, [applyCoordinate]);

  useEffect(() => {
    const handleKeyDown = (event: KeyboardEvent) => {
      if (event.defaultPrevented) return;
      if (isEditableTarget(event.target)) return;

      if (
        !event.altKey &&
        !event.ctrlKey &&
        !event.metaKey &&
        !event.shiftKey &&
        (event.key === "[" || event.key === "]") &&
        surfaceRef.current === "changes" &&
        deltaRef.current
      ) {
        const d = deltaRef.current;
        const step = event.key === "]" ? 1 : -1;
        if (modeRef.current === "group") {
          const doc = buildGroupDocument(d);
          const items = buildGroupStageItems(doc);
          const idx = resolveGroupStageIndex(items, doc, selectionRef.current);
          const target = items[idx + step];
          if (target) {
            event.preventDefault();
            handleSelect(selectionForGroupStageItem(target));
          }
        } else {
          const fileDoc = buildFileLayout(d);
          const items = buildFileStageItems(fileDoc, d.files);
          const idx = resolveFileStageIndex(items, d, selectionRef.current);
          const target = items[idx + step];
          if (target) {
            event.preventDefault();
            handleSelect(selectionForFileStageItem(target));
          }
        }
        return;
      }

      if (surfaceRef.current !== "code") return;
      if (isInsideConsolePane(event.target)) return;
      if (!event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) {
        return;
      }
      if (event.key === "ArrowLeft") {
        if (trailRef.current.index > 0) {
          event.preventDefault();
          handleTrailBack();
        }
      } else if (event.key === "ArrowRight") {
        if (
          trailRef.current.index >= 0 &&
          trailRef.current.index < trailRef.current.entries.length - 1
        ) {
          event.preventDefault();
          handleTrailForward();
        }
      }
    };
    window.addEventListener("keydown", handleKeyDown);
    return () => window.removeEventListener("keydown", handleKeyDown);
  }, [handleTrailBack, handleTrailForward, handleSelect]);

  const handleOpenNeighborhood = useCallback(
    (symbolId: string) => {
      const symbol = deltaRef.current?.symbols.find((s) => s.id === symbolId);
      const file = symbol ? symbolFile(symbol) : undefined;
      const span = symbol?.after_span ?? symbol?.before_span;
      neighborhoodSeqRef.current += 1;
      setNeighborhoodRequest({
        symbolId,
        seq: neighborhoodSeqRef.current,
      });
      if (file) {
        navigateToCoordinate({
          kind: "symbol",
          id: symbolId,
          label: formatFileLineLabel(file, span?.start_line),
          file,
          line: span?.start_line,
          surface: "code",
          changesMode: modeRef.current,
        });
      } else {
        setSurface("code");
      }
    },
    [navigateToCoordinate],
  );

  const handleSurfaceChange = useCallback(
    (nextSurface: WorkspaceSurface) => {
      if (nextSurface === surfaceRef.current) return;
      if (nextSurface === "code") {
        const active = activeTrailEntry(trailRef.current);
        if (active && active.coordinate.kind !== "task") {
          applyCoordinate({ ...active.coordinate, surface: "code" });
        } else {
          setSurface("code");
        }
        return;
      }
      const cursor = lastCodeCursorRef.current;
      let coord: Coordinate | null = null;
      if (cursor && deltaRef.current) {
        const symbol = deltaRef.current.symbols.find((s) => {
          const file = symbolFile(s);
          const span = s.after_span ?? s.before_span;
          return (
            file === cursor.file &&
            span !== undefined &&
            span.start_line <= cursor.line &&
            cursor.line <= span.end_line
          );
        });
        if (symbol) {
          coord = buildSymbolCoordinate(
            deltaRef.current,
            symbol.id,
            "changes",
            modeRef.current,
          );
        } else if (
          deltaRef.current.files.some((file) => file.file === cursor.file)
        ) {
          coord = {
            kind: "file",
            file: cursor.file,
            line: cursor.line,
            label: formatFileLineLabel(cursor.file, cursor.line),
            surface: "changes",
            changesMode: "file",
          };
        }
      }
      if (!coord) {
        const active = activeTrailEntry(trailRef.current);
        if (active && active.coordinate.kind !== "task") {
          coord = { ...active.coordinate, surface: "changes" };
        }
      }
      if (coord) {
        applyCoordinate(coord);
      } else {
        setFileJumpOpen(false);
        setSurface("changes");
      }
    },
    [applyCoordinate],
  );

  const handleOpenPath = useCallback(
    (file: string, line?: number, endLine?: number) => {
      const targetLine = line && line > 0 ? line : 1;
      navigateToCoordinate({
        kind: "file",
        file,
        line: targetLine,
        endLine,
        label: formatFileLineLabel(file, targetLine, endLine),
        surface: "code",
      });
    },
    [navigateToCoordinate],
  );

  const handleFileJumpOpen = useCallback(
    (path: string) => {
      setFileJumpOpen(false);
      handleOpenPath(path, 1);
    },
    [handleOpenPath],
  );

  const handleFileJumpRetry = useCallback(() => {
    setFileJumpSeq((seq) => seq + 1);
  }, []);

  const handleNavigateAnchor = useCallback(
    (anchor: TaskAnchorFields) => {
      const coordinate = anchorCoordinate(
        deltaRef.current,
        anchor,
        modeRef.current,
      );
      if (coordinate) {
        navigateToCoordinate(coordinate);
      }
    },
    [navigateToCoordinate],
  );

  const handleDiffLspNavigate = useCallback(
    (file: string, line: number, column: number, action: DiffLspAction) => {
      navigateToCoordinate({
        kind: "file",
        file,
        line,
        label: formatFileLineLabel(file, line),
        surface: "code",
      });
      codeLspSeqRef.current += 1;
      setCodeLspRequest({
        file,
        line,
        column,
        mode: action,
        seq: codeLspSeqRef.current,
      });
    },
    [navigateToCoordinate],
  );

  const diffLspContextValue = useMemo(
    () => (repo ? { repo, onLspNavigate: handleDiffLspNavigate } : null),
    [repo, handleDiffLspNavigate],
  );

  const resolveSymbol = useCallback((symbol: string) => {
    const symbols = deltaRef.current?.symbols ?? [];
    let matches = symbols.filter(
      (item) => item.qualified_name === symbol || item.name === symbol,
    );
    if (matches.length === 0) {
      matches = symbols.filter(
        (item) =>
          item.qualified_name.endsWith(`::${symbol}`) ||
          item.qualified_name.endsWith(`.${symbol}`),
      );
    }
    if (matches.length !== 1) return null;
    const matched = matches[0];
    const file = symbolFile(matched);
    const span = matched.after_span ?? matched.before_span;
    if (!file || !span) return null;
    return { file, line: span.start_line, endLine: span.end_line };
  }, []);

  const headRef = delta?.head_ref;
  const handleLoadContext = useCallback(
    (file: string, startLine: number, endLine: number) => {
      if (!repo) return Promise.resolve([]);
      const gitRef =
        headRef && headRef !== "working-tree" ? headRef : undefined;
      return fetchFileLines(repo, file, startLine, endLine, gitRef);
    },
    [repo, headRef],
  );

  const applyRepoNow = useCallback(
    async (nextRepo: string) => {
      setLoading(true);
      setSnapshotReady(false);
      setError(null);
      setCodeMapState(INITIAL_CODE_MAP_STATE);
      setLspTargets({});
      try {
        const loaded = await loadRepo(nextRepo);
        const canonical = loaded.repo;
        setRepo(canonical);
        setOpenFiles([]);
        setActiveCodeFile(null);
        setFileJumpOpen(false);
        setFileJumpFiles([]);
        setFileJumpTruncated(false);
        setFileJumpError(null);
        let health = await fetchHealth();
        setCodeMapState(codeMapStateFromHealth(health));
        while (health.ready === false && health.phase !== "error") {
          await new Promise((resolve) => window.setTimeout(resolve, 100));
          health = await fetchHealth();
          setCodeMapState(codeMapStateFromHealth(health));
        }
        if (health.phase === "error") {
          setError(health.error ?? "Snapshot warmup failed");
          setSnapshotReady(false);
          setLoading(false);
          return;
        }
        setSnapshotReady(true);
        await loadDelta(canonical);
      } catch (e) {
        setError(e instanceof Error ? e.message : String(e));
        setLoading(false);
      }
    },
    [loadDelta],
  );

  const handleApplyRepo = useCallback(
    (nextRepo: string) => {
      if (nextRepo === repo) return;
      void (async () => {
        try {
          const state = await fetchAgentStates();
          if (state.running_session_ids.length > 0) {
            setFileJumpOpen(false);
            setPendingSwitchRepo(nextRepo);
            return;
          }
        } catch {
          // If state cannot be loaded, proceed with the explicit repo load.
        }
        await applyRepoNow(nextRepo);
      })();
    },
    [repo, applyRepoNow],
  );

  const confirmSwitchRepo = useCallback(async () => {
    const nextRepo = pendingSwitchRepo;
    if (!nextRepo) return;
    setPendingSwitchRepo(null);
    try {
      await stopAgent();
    } catch {
      // Repo load also stops any in-flight agent server-side.
    }
    await applyRepoNow(nextRepo);
  }, [pendingSwitchRepo, applyRepoNow]);

  const fallbackAnchor = useMemo(
    () => anchorFromCoordinate(activeTrailEntry(trail)?.coordinate),
    [trail],
  );
  const fileJumpContextFile = useMemo(() => {
    const coordinate = activeTrailEntry(trail)?.coordinate;
    const file =
      coordinate && "file" in coordinate ? (coordinate.file ?? null) : null;
    return file ?? activeCodeFile;
  }, [trail, activeCodeFile]);
  const activeMode = hasVisitedFileView ? mode : deferredMode;
  const showFileView = hasVisitedFileView || deferredMode === "file";
  const lspStatusItems = useMemo(
    () => buildLspStatusItems(languagePacks, lspTargets),
    [languagePacks, lspTargets],
  );
  const packCoversLanguage = (pack: LanguagePackInfo, langKey: string) =>
    pack.languages.some((lang) => {
      const normalized = lang.toLowerCase();
      if (langKey === "ts") {
        return (
          normalized === "typescript" ||
          normalized === "tsx" ||
          normalized === "ts"
        );
      }
      if (langKey === "js") {
        return (
          normalized === "javascript" ||
          normalized === "jsx" ||
          normalized === "js" ||
          normalized === "javascriptreact"
        );
      }
      return normalized === langKey;
    });
  const missingPackLanguages = Array.from(
    new Set(
      Object.entries(delta?.fidelity ?? {})
        .filter(([, value]) => value !== "semantic")
        .map(([langKey]) => langKey)
        .filter(
          (langKey) =>
            !languagePacks.some(
              (pack) =>
                pack.installed &&
                pack.status === "ready" &&
                packCoversLanguage(pack, langKey),
            ),
        ),
    ),
  );

  const handleTasksResizePointerDown = (
    e: React.PointerEvent<HTMLHRElement>,
  ) => {
    if (e.button !== 0) return;
    const tasksEl = tasksPaneRef.current;
    const workspaceEl = workspaceRef.current;
    if (!tasksEl || !workspaceEl) return;
    e.preventDefault();
    const startWidth = tasksEl.getBoundingClientRect().width;
    const workspaceWidth = workspaceEl.getBoundingClientRect().width;
    const clampedStart = clampTasksPaneWidth(startWidth, workspaceWidth);
    tasksResizeDragRef.current = {
      pointerId: e.pointerId,
      startX: e.clientX,
      startWidth: clampedStart,
      workspaceWidth,
      lastWidth: clampedStart,
    };
    e.currentTarget.setPointerCapture(e.pointerId);
    setResizingTasksPane(true);
  };

  const handleTasksResizePointerMove = (
    e: React.PointerEvent<HTMLHRElement>,
  ) => {
    const drag = tasksResizeDragRef.current;
    if (!drag || drag.pointerId !== e.pointerId) return;
    const nextWidth = clampTasksPaneWidth(
      drag.startWidth + (e.clientX - drag.startX),
      drag.workspaceWidth,
    );
    if (nextWidth !== drag.lastWidth) {
      drag.lastWidth = nextWidth;
      setTasksPaneWidth(nextWidth);
    }
  };

  const finishTasksResize = (
    pointerId: number,
    target?: HTMLHRElement | null,
  ) => {
    const drag = tasksResizeDragRef.current;
    if (!drag || drag.pointerId !== pointerId) return;
    tasksResizeDragRef.current = null;
    if (target?.hasPointerCapture(pointerId)) {
      target.releasePointerCapture(pointerId);
    }
    setResizingTasksPane(false);
    persistTasksPaneWidth(drag.lastWidth);
  };

  const handleTasksResizeKeyDown = (e: React.KeyboardEvent<HTMLHRElement>) => {
    const workspaceWidth = workspaceRef.current?.getBoundingClientRect().width;
    if (e.key === "ArrowLeft" || e.key === "ArrowRight") {
      e.preventDefault();
      const step = e.shiftKey ? 48 : 16;
      const currentWidth =
        tasksPaneRef.current?.getBoundingClientRect().width ??
        tasksPaneWidth ??
        TASKS_PANE_MIN_W;
      const delta = e.key === "ArrowRight" ? step : -step;
      const nextWidth = clampTasksPaneWidth(
        currentWidth + delta,
        workspaceWidth,
      );
      setTasksPaneWidth(nextWidth);
      persistTasksPaneWidth(nextWidth);
    } else if (e.key === "Home") {
      e.preventDefault();
      setTasksPaneWidth(TASKS_PANE_MIN_W);
      persistTasksPaneWidth(TASKS_PANE_MIN_W);
    } else if (e.key === "End") {
      e.preventDefault();
      const maxWidth = tasksPaneMaxWidth(workspaceWidth);
      setTasksPaneWidth(maxWidth);
      persistTasksPaneWidth(maxWidth);
    } else if (e.key === "0") {
      e.preventDefault();
      setTasksPaneWidth(null);
      persistTasksPaneWidth(null);
    }
  };

  const handleTasksResizeDoubleClick = () => {
    setTasksPaneWidth(null);
    persistTasksPaneWidth(null);
  };

  if (booting) {
    return (
      <div className={styles.app}>
        <EmptyState>Loading…</EmptyState>
      </div>
    );
  }

  if (!repo) {
    return (
      <WelcomeScreen
        error={error}
        loading={loading}
        theme={theme}
        onThemeChange={setTheme}
        onChoose={handleApplyRepo}
        onError={(message) => setError(message)}
      />
    );
  }

  return (
    <div className={styles.app}>
      <TopBar
        repo={repo}
        loading={loading}
        settingsOpen={showSettingsModal}
        theme={theme}
        onThemeChange={setTheme}
        onApplyRepo={handleApplyRepo}
        onRepoError={(message) => setError(message)}
        onOpenSettings={openSettingsModal}
      />

      {error && <ErrorBanner variant="strip">{error}</ErrorBanner>}

      {missingPackLanguages.length > 0 && repo && (
        <div className={styles.packBanner}>
          <span>
            Deeper indexing isn&apos;t set up for{" "}
            {missingPackLanguages.join(", ")}. Using basic analysis.
          </span>
          <Button variant="link" onClick={openSettingsModal}>
            Open Language Servers
          </Button>
        </div>
      )}

      <TasksProvider
        key={repo}
        repo={repo}
        snapshotReady={snapshotReady}
        settingsVersion={settingsVersion}
        delta={delta}
        onOpenSettings={openSettingsModal}
        onOpenPath={handleOpenPath}
        resolveSymbol={resolveSymbol}
        subscribeAgentEvents={subscribeAgentEvents}
        onNavigateAnchor={handleNavigateAnchor}
        onSendPrompt={({
          sessionId,
          prompt,
          model,
          reasoningEffort,
          profileId,
          apiKey,
          baseUrl,
          anchor,
        }) =>
          sendAgentPrompt({
            session_id: sessionId,
            repo,
            model,
            reasoning_effort: reasoningEffort,
            model_provider_id: profileId,
            prompt,
            api_key: apiKey,
            base_url: baseUrl,
            anchor: anchor ?? null,
          })
        }
        onStop={async (sessionId) => {
          await stopAgent(sessionId);
        }}
      >
        <div
          className={styles.workspace}
          ref={handleWorkspaceRef}
          data-resizing={resizingTasksPane ? "true" : undefined}
        >
          <aside
            className={styles.tasksPane}
            ref={tasksPaneRef}
            aria-label={leftPaneMode === "console" ? "Console" : "Tasks"}
            style={
              tasksPaneWidth !== null
                ? ({
                    "--tasks-pane-w": `${tasksPaneWidth}px`,
                  } as React.CSSProperties)
                : undefined
            }
          >
            <div className={styles.tasksInner}>
              <LeftPaneHeader
                mode={leftPaneMode}
                onModeChange={setLeftPaneMode}
              />
              <div className={styles.leftPaneStack}>
                <div
                  className={`${styles.leftPaneView} ${leftPaneMode !== "tasks" ? styles.leftPaneViewHidden : ""}`}
                  aria-hidden={leftPaneMode !== "tasks"}
                  inert={leftPaneMode !== "tasks"}
                >
                  <AgentPane key={repo} />
                </div>
                <div
                  className={`${styles.leftPaneView} ${leftPaneMode !== "console" ? styles.leftPaneViewHidden : ""}`}
                  aria-hidden={leftPaneMode !== "console"}
                  inert={leftPaneMode !== "console"}
                >
                  <ConsolePane
                    key={repo}
                    repo={repo}
                    active={leftPaneMode === "console"}
                  />
                </div>
              </div>
            </div>
          </aside>
          <hr
            aria-orientation="vertical"
            aria-label="Resize tasks pane"
            aria-valuemin={TASKS_PANE_MIN_W}
            aria-valuemax={tasksPaneMaxWidth(workspaceWidthPx ?? undefined)}
            aria-valuenow={
              tasksPaneWidth === null
                ? undefined
                : clampTasksPaneWidth(
                    tasksPaneWidth,
                    workspaceWidthPx ?? undefined,
                  )
            }
            tabIndex={0}
            title="Drag to resize tasks pane (double-click to reset)"
            className={styles.tasksResizeHandle}
            data-dragging={resizingTasksPane ? "true" : undefined}
            onPointerDown={handleTasksResizePointerDown}
            onPointerMove={handleTasksResizePointerMove}
            onPointerUp={(e) => finishTasksResize(e.pointerId, e.currentTarget)}
            onPointerCancel={(e) =>
              finishTasksResize(e.pointerId, e.currentTarget)
            }
            onLostPointerCapture={(e) => finishTasksResize(e.pointerId)}
            onKeyDown={handleTasksResizeKeyDown}
            onDoubleClick={handleTasksResizeDoubleClick}
          />
          <main className={styles.mainPanel}>
            <WorkspaceTopBar
              surface={surface}
              onSurfaceChange={handleSurfaceChange}
              repo={repo}
              hasUnsavedFiles={openFiles.some((file) => file.dirty)}
              trail={trail}
              onTrailBack={handleTrailBack}
              onTrailForward={handleTrailForward}
              onOpenFileJump={() => setFileJumpOpen(true)}
            />
            <div className={styles.surfaceViewport} ref={mainPanelRef}>
              <div
                className={`${styles.surfacePane} ${surface !== "changes" ? styles.surfacePaneHidden : ""}`}
                data-surface="changes"
                aria-hidden={surface !== "changes"}
                inert={surface !== "changes"}
              >
                <DiffLspContext.Provider value={diffLspContextValue}>
                  {delta ? (
                    <>
                      <ImpactOutline
                        delta={delta}
                        mode={mode}
                        onModeChange={setMode}
                        selection={selection}
                        onSelect={handleSelect}
                      />
                      <div className={styles.viewStack}>
                        <div
                          className={`${styles.viewPane} ${activeMode !== "group" ? styles.viewPaneHidden : ""}`}
                          aria-hidden={activeMode !== "group"}
                          inert={activeMode !== "group"}
                        >
                          <GroupView
                            key={viewEpoch}
                            delta={delta}
                            selection={selection}
                            scrollTarget={scrollTargets.group}
                            onSelect={handleSelect}
                            onJumpToSymbol={handleJumpToSymbol}
                            onOpenNeighborhood={handleOpenNeighborhood}
                            onLoadContext={handleLoadContext}
                          />
                        </div>
                        {showFileView && (
                          <div
                            className={`${styles.viewPane} ${activeMode !== "file" ? styles.viewPaneHidden : ""}`}
                            aria-hidden={activeMode !== "file"}
                            inert={activeMode !== "file"}
                          >
                            <FileView
                              key={viewEpoch}
                              delta={delta}
                              selection={selection}
                              scrollTarget={scrollTargets.file}
                              onSelect={handleSelect}
                              onJumpToSymbol={handleJumpToSymbol}
                              onOpenNeighborhood={handleOpenNeighborhood}
                              onLoadContext={handleLoadContext}
                            />
                          </div>
                        )}
                      </div>
                    </>
                  ) : (
                    <EmptyState>
                      {!snapshotReady
                        ? "Preparing repository snapshot…"
                        : loading
                          ? "Analyzing changes…"
                          : "No repository loaded."}
                    </EmptyState>
                  )}
                </DiffLspContext.Provider>
              </div>
              <div
                className={`${styles.surfacePane} ${surface !== "code" ? styles.surfacePaneHidden : ""}`}
                data-surface="code"
                aria-hidden={surface !== "code"}
                inert={surface !== "code"}
              >
                <CodeWorkspace
                  key={repo}
                  repo={repo}
                  delta={delta}
                  active={surface === "code"}
                  focusRequest={codeFocusRequest}
                  neighborhoodRequest={neighborhoodRequest}
                  lspRequest={codeLspRequest}
                  languagePacks={languagePacks}
                  onNavigate={navigateToCoordinate}
                  onCursorChange={(file, line) => {
                    lastCodeCursorRef.current = { file, line };
                  }}
                  onActiveFileChange={setActiveCodeFile}
                  onOpenFilesChange={setOpenFiles}
                  onOpenSettings={openSettingsModal}
                />
              </div>
              <TaskCanvasLayer
                delta={delta}
                surface={surface}
                mainPanelRef={mainPanelRef}
                codeCursorRef={lastCodeCursorRef}
                fallbackAnchor={fallbackAnchor}
              />
              {surface === "code" && fileJumpOpen && repo && (
                <FileJumpPlate
                  files={fileJumpFiles}
                  openFiles={openFiles}
                  contextFile={fileJumpContextFile}
                  loading={fileJumpLoading}
                  error={fileJumpError}
                  truncated={fileJumpTruncated}
                  onOpen={handleFileJumpOpen}
                  onClose={() => setFileJumpOpen(false)}
                  onRetry={handleFileJumpRetry}
                />
              )}
            </div>
          </main>
        </div>
      </TasksProvider>

      <StatusBar
        codeMap={codeMapState}
        lspItems={lspStatusItems}
        onOpenSettings={openSettingsModal}
      />

      {pendingSwitchRepo && (
        <Modal
          aria-label="Switch repository"
          header={
            <h3 className={styles.modalTitle}>
              Stop running agents and switch repo?
            </h3>
          }
          actions={
            <>
              <Button onClick={() => setPendingSwitchRepo(null)}>Cancel</Button>
              <Button
                variant="primary"
                onClick={() => void confirmSwitchRepo()}
              >
                Stop agents & switch
              </Button>
            </>
          }
        >
          <p className={styles.modalBody}>
            One or more agent sessions are running in <code>{repo}</code>.
            Switching to <code>{pendingSwitchRepo}</code> will stop all
            in-flight turns and clear active session bindings. Persisted session
            history remains.
          </p>
        </Modal>
      )}

      {showSettingsModal && (
        <SettingsModal
          onClose={() => setShowSettingsModal(false)}
          onSettingsChanged={() => setSettingsVersion((v) => v + 1)}
          currentRepo={repo}
          onSelectRepo={handleApplyRepo}
        />
      )}

      {packSetupOpen && (
        <Modal
          aria-label="Choose languages"
          header={<h3 className={styles.modalTitle}>Choose your languages</h3>}
          onClose={() => setPackSetupOpen(false)}
        >
          <div className={styles.packSetupBody}>
            <p className={styles.packSetupIntro}>
              Pick the languages you use for deeper code analysis. Basic
              navigation works out of the box.
            </p>
            {packSetupError && (
              <ErrorBanner variant="text">{packSetupError}</ErrorBanner>
            )}
            {packSetupPacks.map((pack) => (
              <label key={pack.id} className={styles.packOption}>
                <input
                  type="checkbox"
                  checked={packSetupSelected.has(pack.id)}
                  onChange={(e) => {
                    setPackSetupSelected((prev) => {
                      const next = new Set(prev);
                      if (e.target.checked) next.add(pack.id);
                      else next.delete(pack.id);
                      return next;
                    });
                  }}
                />
                <span className={styles.packOptionText}>
                  <strong>{pack.name}</strong>
                  <span className={styles.packOptionDesc}>
                    {pack.description}
                  </span>
                </span>
              </label>
            ))}
            <div className={styles.packSetupActions}>
              <Button
                onClick={() => void handleSavePackSetup()}
                disabled={packSetupSaving}
              >
                {packSetupSaving ? "Installing…" : "Continue"}
              </Button>
            </div>
          </div>
        </Modal>
      )}
    </div>
  );
};
