import React, {
  useCallback,
  useDeferredValue,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { CircleAlert, Loader2, Map as MapIcon } from "lucide-react";
import styles from "./App.module.css";
import {
  Button,
  ClusterView,
  EmptyState,
  ErrorBanner,
  ImpactOutline,
  Modal,
  ModuleView,
  NeighborhoodDrawer,
  type NeighborhoodResponse,
  type ScrollTarget,
  type Selection,
  type SidebarMode,
  type SystemDelta,
} from "@topo-code/ui";
import { AgentPane } from "./AgentPane";
import { SettingsModal } from "./SettingsModal";
import {
  configureLanguagePacks,
  fetchDelta,
  fetchFileLines,
  fetchAgentStates,
  fetchHealth,
  fetchLanguagePacks,
  fetchSemanticStatus,
  loadRepo,
  fetchNeighborhood,
  pickRepoFolder,
  resetAgent,
  sendAgentPrompt,
  stopAgent,
  subscribeServerEvents,
  type AgentEvent,
  type HealthStatus,
  type LanguagePackInfo,
  type LspServerState,
  type LspTargetStatus,
  type SemanticProgressEvent,
} from "./client";

function repoBasename(repoKey: string): string {
  const trimmed = repoKey.replace(/[\\/]+$/, "");
  const idx = Math.max(trimmed.lastIndexOf("/"), trimmed.lastIndexOf("\\"));
  return idx >= 0 ? trimmed.slice(idx + 1) || repoKey : repoKey;
}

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
      <span className={styles.repoPickerPath} title={repo}>
        {repoBasename(repo)}
      </span>
      <Button
        size="xs"
        onClick={() => void handlePick()}
        disabled={loading || picking}
        title="Open folder picker…"
      >
        {picking ? "Picking…" : "Choose Folder"}
      </Button>
    </div>
  );
};

interface WelcomeScreenProps {
  error: string | null;
  loading: boolean;
  onChoose: (repoPath: string) => void;
  onError: (message: string) => void;
}

const WelcomeScreen: React.FC<WelcomeScreenProps> = ({
  error,
  loading,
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
    targets
      .map((target) => target.root)
      .filter((root) => root && root !== ".");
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
      (target) => target.progress?.title || target.progress?.message || target.message,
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
    return parts.join(" · ");
  }
  if (status === "idle") {
    const roots = rootLabels(active);
    const where = roots.length > 0 ? ` (${roots.join(", ")})` : "";
    return `${label} language server idle — will index on first use${where}`;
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

interface StatusBarProps {
  repo: string;
  loading: boolean;
  codeMap: CodeMapStatusState;
  lspItems: LspStatusItem[];
  settingsOpen: boolean;
  onApplyRepo: (nextRepo: string) => void;
  onRepoError: (message: string) => void;
  onOpenSettings: () => void;
}

const StatusBar: React.FC<StatusBarProps> = ({
  repo,
  loading,
  codeMap,
  lspItems,
  settingsOpen,
  onApplyRepo,
  onRepoError,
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
    <footer className={styles.statusbar} aria-label="Workspace status">
      <div className={styles.statusActions}>
        <RepoPicker
          repo={repo}
          loading={loading}
          onApply={onApplyRepo}
          onError={onRepoError}
        />
        <Button
          size="xs"
          variant={settingsOpen ? "active" : "default"}
          onClick={onOpenSettings}
          title="App, Model & Search Settings"
        >
          Settings
        </Button>
      </div>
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
                size={12}
                className={styles.statusSpinner}
                aria-hidden="true"
              />
            )}
            {item.status === "error" && (
              <CircleAlert size={12} aria-hidden="true" />
            )}
            <span>{item.label}</span>
          </button>
        ))}
        <span
          className={`${styles.statusItem} ${codeMap.status === "error" ? styles.statusError : ""}`}
          title={codeMapTitle}
          aria-label={codeMapTitle}
        >
          {codeMap.status === "loading" ? (
            <Loader2
              size={13}
              className={styles.statusSpinner}
              aria-hidden="true"
            />
          ) : codeMap.status === "error" ? (
            <CircleAlert size={13} aria-hidden="true" />
          ) : (
            <MapIcon size={13} aria-hidden="true" />
          )}
        </span>
      </div>
    </footer>
  );
};

export const App: React.FC = () => {
  const [repo, setRepo] = useState<string | null>(null);
  const [booting, setBooting] = useState(true);
  const [delta, setDelta] = useState<SystemDelta | null>(null);
  const [mode, setMode] = useState<SidebarMode>("flow");
  const deferredMode = useDeferredValue(mode);
  const [hasVisitedModule, setHasVisitedModule] = useState(false);
  const [selection, setSelection] = useState<Selection>(null);
  const [scrollTargets, setScrollTargets] = useState<
    Record<SidebarMode, ScrollTarget | null>
  >({
    flow: null,
    module: null,
  });
  const scrollSeqRef = useRef(0);
  const [loading, setLoading] = useState(false);
  const [snapshotReady, setSnapshotReady] = useState(false);
  const [pendingSwitchRepo, setPendingSwitchRepo] = useState<string | null>(null);
  const [codeMapState, setCodeMapState] = useState<CodeMapStatusState>(
    INITIAL_CODE_MAP_STATE,
  );
  const [lspTargets, setLspTargets] = useState<Record<string, LspTargetStatus>>({});
  const lspEventSeqRef = useRef(0);
  const lspTargetEventSeqRef = useRef<Record<string, number>>({});
  const [error, setError] = useState<string | null>(null);
  const [scrollResetSignal, setScrollResetSignal] = useState(0);

  const [showSettingsModal, setShowSettingsModal] = useState(false);
  const [settingsVersion, setSettingsVersion] = useState(0);
  const [languagePacks, setLanguagePacks] = useState<LanguagePackInfo[]>([]);
  const [packSetupOpen, setPackSetupOpen] = useState(false);
  const [packSetupPacks, setPackSetupPacks] = useState<LanguagePackInfo[]>([]);
  const [packSetupSelected, setPackSetupSelected] = useState<Set<string>>(new Set());
  const [packSetupSaving, setPackSetupSaving] = useState(false);
  const [packSetupError, setPackSetupError] = useState<string | null>(null);
  const agentEventListenersRef = useRef<Set<(ev: AgentEvent) => void>>(new Set());

  useEffect(() => {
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
      setSettingsVersion((v) => v + 1);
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

  const nextSeq = () => {
    scrollSeqRef.current += 1;
    return scrollSeqRef.current;
  };

  if (deferredMode === "module" && !hasVisitedModule) {
    setHasVisitedModule(true);
  }

  const loadDelta = useCallback(async (targetRepo: string) => {
    setLoading(true);
    setError(null);
    setNeighborhood(null);
    setHasVisitedModule(false);
    setScrollTargets({ flow: null, module: null });
    setScrollResetSignal((s) => s + 1);
    try {
      const { delta: d } = await fetchDelta(targetRepo);
      setDelta(d);
      const firstChanged = d.nodes.find((n) => n.role === "changed");
      if (firstChanged) {
        setSelection({ type: "node", id: firstChanged.id });
      } else if (d.unmapped_hunks.length > 0) {
        setSelection({ type: "unmapped", file: d.unmapped_hunks[0].file });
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
        if (prev?.type === "node" && d.nodes.some((n) => n.id === prev.id)) {
          return prev;
        }
        if (prev?.type === "unmapped" && d.unmapped_hunks.some((u) => u.file === prev.file)) {
          return prev;
        }
        const firstChanged = d.nodes.find((n) => n.role === "changed");
        if (firstChanged) return { type: "node", id: firstChanged.id };
        if (d.unmapped_hunks.length > 0) {
          return { type: "unmapped", file: d.unmapped_hunks[0].file };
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
        const initialRepo = h.active_repo || h.repo || h.default_repo || null;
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
    setLspTargets({});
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
        if (!prog.pack_id) return;
        if (prog.repo && prog.repo !== repo) return;
        const root = prog.root ?? ".";
        const state = prog.state ?? (prog.phase as LspServerState | undefined);
        if (!state) return;
        const key = lspTargetKey(prog.pack_id!, root);
        const seq = (lspEventSeqRef.current += 1);
        lspTargetEventSeqRef.current[key] = seq;
        setLspTargets((prev) => {
          const previous = prev[key];
          return {
            ...prev,
            [key]: {
              pack_id: prog.pack_id!,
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

  useEffect(() => {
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
  }, [repo, snapshotReady, settingsVersion]);

  const changedNodeIds = useMemo(
    () =>
      new Set(
        delta?.nodes.filter((n) => n.role === "changed").map((n) => n.id) ?? [],
      ),
    [delta],
  );

  const handleSelect = (sel: Selection) => {
    setSelection(sel);
    setNeighborhood(null);
    if (!sel) return;
    let target: ScrollTarget | null = null;
    if (sel.type === "node") {
      target = { type: "node", id: sel.id, seq: nextSeq() };
    } else if (sel.type === "flow") {
      target = { type: "flow", clusterId: sel.id, seq: nextSeq() };
    } else if (sel.type === "file") {
      target = { type: "file", file: sel.file, seq: nextSeq() };
    } else if (sel.type === "unmapped") {
      target = { type: "unmapped", file: sel.file, seq: nextSeq() };
    }
    if (target) {
      setScrollTargets((prev) => ({ ...prev, [mode]: target }));
    }
  };

  const modeRef = useRef(mode);
  modeRef.current = mode;

  const handleJumpToNode = useCallback((nodeId: string) => {
    setSelection({ type: "node", id: nodeId });
    const target: ScrollTarget = { type: "node", id: nodeId, seq: nextSeq() };
    const active = modeRef.current;
    setScrollTargets((prev) => ({ ...prev, [active]: target }));
  }, []);

  const handleOpenNeighborhood = useCallback(
    async (nodeId: string) => {
      if (!repo) return;
      setNeighborLoading(true);
      try {
        const res = await fetchNeighborhood(repo, nodeId);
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

  const activeMode = hasVisitedModule ? mode : deferredMode;
  const showModule = hasVisitedModule || deferredMode === "module";
  const lspStatusItems = useMemo(
    () => buildLspStatusItems(languagePacks, lspTargets),
    [languagePacks, lspTargets],
  );
  const packCoversLanguage = (pack: LanguagePackInfo, langKey: string) =>
    pack.languages.some((lang) => {
      const normalized = lang.toLowerCase();
      if (langKey === "ts") {
        return normalized === "typescript" || normalized === "tsx" || normalized === "ts";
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
        onChoose={handleApplyRepo}
        onError={(message) => setError(message)}
      />
    );
  }

  return (
    <div className={styles.app}>
      {error && <ErrorBanner variant="strip">{error}</ErrorBanner>}

      {delta && delta.diagnostics && delta.diagnostics.length > 0 && (
        <div
          style={{
            maxHeight: 160,
            overflowY: "auto",
            padding: "8px 14px",
            fontSize: "0.78rem",
            background: "var(--red-bg)",
            borderBottom: "1px solid var(--red-border)",
            display: "flex",
            flexDirection: "column",
            gap: 4,
          }}
        >
          <strong>
            Diagnostics ({delta.diagnostics.length})
          </strong>
          {delta.diagnostics.slice(0, 50).map((diag, idx) => (
            <div key={`${diag.file}:${diag.start_line}:${diag.start_column}:${idx}`}>
              <code>
                {diag.file}:{diag.start_line}:{diag.start_column}
              </code>{" "}
              <span style={{ textTransform: "uppercase", fontSize: "0.68rem", opacity: 0.8 }}>
                {diag.severity}
              </span>{" "}
              {diag.message}
            </div>
          ))}
        </div>
      )}

      {missingPackLanguages.length > 0 && repo && (
        <div
          style={{
            display: "flex",
            alignItems: "center",
            gap: 10,
            padding: "4px 12px",
            fontSize: "0.78rem",
            background: "var(--neutral-bg)",
            borderBottom: "1px solid var(--neutral-border)",
          }}
        >
          <span>
            Deeper indexing isn&apos;t set up for {missingPackLanguages.join(", ")}.
            {" "}Using basic analysis.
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
                  className={`${styles.viewPane} ${activeMode !== "flow" ? styles.viewPaneHidden : ""}`}
                  aria-hidden={activeMode !== "flow"}
                  inert={activeMode !== "flow"}
                >
                  <ClusterView
                    delta={delta}
                    scrollTarget={scrollTargets.flow}
                    onJumpToNode={handleJumpToNode}
                    onOpenNeighborhood={handleOpenNeighborhood}
                    onLoadContext={handleLoadContext}
                    scrollResetSignal={scrollResetSignal}
                  />
                </div>
                {showModule && (
                  <div
                    className={`${styles.viewPane} ${activeMode !== "module" ? styles.viewPaneHidden : ""}`}
                    aria-hidden={activeMode !== "module"}
                    inert={activeMode !== "module"}
                  >
                    <ModuleView
                      delta={delta}
                      scrollTarget={scrollTargets.module}
                      onJumpToNode={handleJumpToNode}
                      onOpenNeighborhood={handleOpenNeighborhood}
                      onLoadContext={handleLoadContext}
                      scrollResetSignal={scrollResetSignal}
                    />
                  </div>
                )}
              </div>
              <NeighborhoodDrawer
                neighborhood={neighborhood}
                loading={neighborLoading}
                changedNodeIds={changedNodeIds}
                onJumpToNode={handleJumpToNode}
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
        repo={repo}
        loading={loading}
        codeMap={codeMapState}
        lspItems={lspStatusItems}
        settingsOpen={showSettingsModal}
        onApplyRepo={handleApplyRepo}
        onRepoError={(message) => setError(message)}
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
              <Button onClick={() => setPendingSwitchRepo(null)}>
                Cancel
              </Button>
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
            One or more agent sessions are running in <code>{repo}</code>. Switching to{" "}
            <code>{pendingSwitchRepo}</code> will stop all in-flight turns and clear
            active session bindings. Persisted session history remains.
          </p>
        </Modal>
      )}

      <SettingsModal
        open={showSettingsModal}
        onClose={() => setShowSettingsModal(false)}
        onSettingsChanged={() => setSettingsVersion((v) => v + 1)}
        currentRepo={repo}
        onSelectRepo={handleApplyRepo}
      />

      {packSetupOpen && (
        <Modal
          aria-label="Choose languages"
          header={<h3 className={styles.modalTitle}>Choose your languages</h3>}
          onClose={() => setPackSetupOpen(false)}
        >
          <div style={{ display: "flex", flexDirection: "column", gap: 10 }}>
            <p style={{ margin: 0, fontSize: "0.85rem", opacity: 0.85 }}>
              Pick the languages you use for deeper code analysis.
              Basic navigation works out of the box.
            </p>
            {packSetupError && <ErrorBanner variant="text">{packSetupError}</ErrorBanner>}
            {packSetupPacks.map((pack) => (
              <label
                key={pack.id}
                style={{
                  display: "flex",
                  alignItems: "flex-start",
                  gap: 8,
                  padding: 8,
                  borderRadius: "var(--radius-lg)",
                  border: "1px solid var(--neutral-border)",
                }}
              >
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
                <span style={{ display: "flex", flexDirection: "column", gap: 2 }}>
                  <strong>{pack.name}</strong>
                  <span style={{ fontSize: "0.75rem", opacity: 0.8 }}>
                    {pack.description}
                  </span>
                </span>
              </label>
            ))}
            <div style={{ display: "flex", justifyContent: "flex-end", gap: 8 }}>
              <Button onClick={() => void handleSavePackSetup()} disabled={packSetupSaving}>
                {packSetupSaving ? "Installing…" : "Continue"}
              </Button>
            </div>
          </div>
        </Modal>
      )}
    </div>
  );
};
