import {
  type AgentEvent,
  AgentPane,
  Button,
  configureLanguagePacks,
  EmptyState,
  ErrorBanner,
  FileView,
  fetchAgentStates,
  fetchDelta,
  fetchFileLines,
  fetchHealth,
  fetchLanguagePacks,
  fetchNeighborhood,
  fetchSemanticStatus,
  GroupView,
  type HealthStatus,
  ICON_SIZE,
  ImpactOutline,
  type LanguagePackInfo,
  type LspServerState,
  type LspTargetStatus,
  loadRepo,
  Modal,
  NeighborhoodDrawer,
  type NeighborhoodResponse,
  pickRepoFolder,
  resetAgent,
  type ScrollTarget,
  type Selection,
  type SemanticProgressEvent,
  SettingsModal,
  type SidebarMode,
  type SystemDelta,
  sendAgentPrompt,
  stopAgent,
  subscribeServerEvents,
} from "@topo-code/ui";
import {
  CircleAlert,
  Folder,
  Loader2,
  Map as MapIcon,
  Moon,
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
import appLogo from "../src-tauri/icons/64x64.png";
import styles from "./App.module.css";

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

interface ThemeToggleProps {
  theme: Theme;
  onChange: (theme: Theme) => void;
}

const ThemeToggle: React.FC<ThemeToggleProps> = ({ theme, onChange }) => (
  <fieldset className={styles.themeToggle} aria-label="Color theme">
    <legend className={styles.srOnly}>Color theme</legend>
    <button
      type="button"
      className={`${styles.themeOption} ${
        theme === "light" ? styles.themeOptionActive : ""
      }`}
      aria-pressed={theme === "light"}
      onClick={() => onChange("light")}
      title="Use light theme"
    >
      <Sun size={ICON_SIZE.xs} aria-hidden="true" />
      <span>Light</span>
    </button>
    <button
      type="button"
      className={`${styles.themeOption} ${
        theme === "dark" ? styles.themeOptionActive : ""
      }`}
      aria-pressed={theme === "dark"}
      onClick={() => onChange("dark")}
      title="Use dark theme"
    >
      <Moon size={ICON_SIZE.xs} aria-hidden="true" />
      <span>Dark</span>
    </button>
  </fieldset>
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
}) => {
  return (
    <header className={styles.topbar}>
      <div className={styles.topActions}>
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
        <ThemeToggle theme={theme} onChange={onThemeChange} />
        <Button
          variant={settingsOpen ? "active" : "default"}
          onClick={onOpenSettings}
          title="Open settings for Topo Code"
        >
          Settings
        </Button>
      </div>
    </header>
  );
};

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

export const App: React.FC = () => {
  const [repo, setRepo] = useState<string | null>(null);
  const [theme, setTheme] = useState<Theme>(readInitialTheme);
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

  const [showSettingsModal, setShowSettingsModal] = useState(false);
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

  const [neighborhood, setNeighborhood] = useState<NeighborhoodResponse | null>(
    null,
  );
  const [neighborLoading, setNeighborLoading] = useState(false);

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
    setNeighborhood(null);
    setHasVisitedFileView(false);
    setScrollTargets({ group: null, file: null });
    setViewEpoch((s) => s + 1);
    try {
      const { delta: d } = await fetchDelta(targetRepo);
      setDelta(d);
      const firstChanged = d.symbols.find((n) => n.role === "changed");
      if (firstChanged) {
        setSelection({ type: "symbol", id: firstChanged.id });
      } else if (d.files.length > 0) {
        setSelection({ type: "file", file: d.files[0].file });
      } else {
        setSelection(null);
      }
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setLoading(false);
    }
  }, []);

  const refreshInFlightRef = useRef(false);
  const refreshPendingRef = useRef<{ repo: string } | null>(null);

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
    return subscribeServerEvents(
      () => {
        refreshDelta(repo);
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
  }, [repo, refreshDelta]);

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

  const changedSymbolIds = useMemo(
    () =>
      new Set(
        delta?.symbols.filter((n) => n.role === "changed").map((n) => n.id) ??
          [],
      ),
    [delta],
  );

  const handleSelect = (sel: Selection) => {
    setSelection(sel);
    setNeighborhood(null);
    if (!sel) return;
    let target: ScrollTarget | null = null;
    if (sel.type === "symbol") {
      target = { type: "symbol", id: sel.id, seq: nextSeq() };
    } else if (sel.type === "group") {
      target = { type: "group", groupId: sel.id, seq: nextSeq() };
    } else if (sel.type === "file_section") {
      target = { type: "file_section", file: sel.file, seq: nextSeq() };
    } else if (sel.type === "file") {
      target = { type: "file", file: sel.file, seq: nextSeq() };
    }
    if (target) {
      setScrollTargets((prev) => ({ ...prev, [mode]: target }));
    }
  };

  const modeRef = useRef(mode);
  modeRef.current = mode;

  const handleJumpToSymbol = useCallback(
    (symbolId: string) => {
      setSelection({ type: "symbol", id: symbolId });
      const target: ScrollTarget = {
        type: "symbol",
        id: symbolId,
        seq: nextSeq(),
      };
      const active = modeRef.current;
      setScrollTargets((prev) => ({ ...prev, [active]: target }));
    },
    [nextSeq],
  );

  const handleOpenNeighborhood = useCallback(
    async (symbolId: string) => {
      if (!repo) return;
      setNeighborLoading(true);
      try {
        const res = await fetchNeighborhood(repo, symbolId);
        setNeighborhood(res);
      } catch (e) {
        setError(e instanceof Error ? e.message : String(e));
      } finally {
        setNeighborLoading(false);
      }
    },
    [repo],
  );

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
      setNeighborhood(null);
      setCodeMapState(INITIAL_CODE_MAP_STATE);
      setLspTargets({});
      try {
        const loaded = await loadRepo(nextRepo);
        const canonical = loaded.repo;
        setRepo(canonical);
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
        onOpenSettings={() => setShowSettingsModal(true)}
      />

      {error && <ErrorBanner variant="strip">{error}</ErrorBanner>}

      {missingPackLanguages.length > 0 && repo && (
        <div className={styles.packBanner}>
          <span>
            Deeper indexing isn&apos;t set up for{" "}
            {missingPackLanguages.join(", ")}. Using basic analysis.
          </span>
          <Button variant="link" onClick={() => setShowSettingsModal(true)}>
            Open Language Servers
          </Button>
        </div>
      )}

      <div className={styles.workspace}>
        <div className={styles.agentWrap}>
          <AgentPane
            key={repo}
            repo={repo}
            snapshotReady={snapshotReady}
            settingsVersion={settingsVersion}
            onOpenSettings={() => setShowSettingsModal(true)}
            subscribeAgentEvents={subscribeAgentEvents}
            onSendPrompt={({
              sessionId,
              prompt,
              model,
              reasoningEffort,
              profileId,
              apiKey,
              baseUrl,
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
              })
            }
            onStop={async (sessionId) => {
              await stopAgent(sessionId);
            }}
            onReset={async (sessionId) => {
              await resetAgent(sessionId);
            }}
          />
        </div>
        <div className={styles.inspectorPane}>
          {delta ? (
            <>
              <ImpactOutline
                delta={delta}
                mode={mode}
                onModeChange={(nextMode) => {
                  setMode(nextMode);
                  setNeighborhood(null);
                }}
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
                    scrollTarget={scrollTargets.group}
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
                      scrollTarget={scrollTargets.file}
                      onJumpToSymbol={handleJumpToSymbol}
                      onOpenNeighborhood={handleOpenNeighborhood}
                      onLoadContext={handleLoadContext}
                    />
                  </div>
                )}
              </div>
              <NeighborhoodDrawer
                neighborhood={neighborhood}
                loading={neighborLoading}
                changedSymbolIds={changedSymbolIds}
                onJumpToSymbol={handleJumpToSymbol}
                onInspectNeighbor={handleOpenNeighborhood}
                onClose={() => setNeighborhood(null)}
              />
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
        </div>
      </div>

      <StatusBar
        codeMap={codeMapState}
        lspItems={lspStatusItems}
        onOpenSettings={() => setShowSettingsModal(true)}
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
