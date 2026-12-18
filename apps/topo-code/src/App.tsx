import React, {
  useCallback,
  useDeferredValue,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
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
  loadRepo,
  fetchNeighborhood,
  pickRepoFolder,
  resetAgent,
  sendAgentPrompt,
  stopAgent,
  subscribeServerEvents,
  type AgentEvent,
  type IndexProgressEvent,
  type LanguagePackInfo,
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
  const [indexProgress, setIndexProgress] = useState<IndexProgressEvent | null>(null);
  const progressClearTimerRef = useRef<number | null>(null);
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
        // Language packs are optional; ignore failures and keep syntax-only mode.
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
    setIndexProgress(null);
    setHasVisitedModule(false);
    setScrollTargets({ flow: null, module: null });
    setScrollResetSignal((s) => s + 1);
    try {
      const d = await fetchDelta(targetRepo);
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
      const d = await fetchDelta(targetRepo);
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
        while (!cancelled && h.ready === false) {
          await new Promise((resolve) => window.setTimeout(resolve, 100));
          h = await fetchHealth();
        }
        if (!cancelled) {
          setSnapshotReady(true);
          await loadDelta(initialRepo);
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
        if (progressClearTimerRef.current !== null) {
          window.clearTimeout(progressClearTimerRef.current);
          progressClearTimerRef.current = null;
        }
        setIndexProgress(prog);
        if (prog.finished) {
          progressClearTimerRef.current = window.setTimeout(() => {
            setIndexProgress(null);
            progressClearTimerRef.current = null;
          }, 5000);
        }
      },
    );
  }, [repo, refreshDelta]);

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
      try {
        const loaded = await loadRepo(nextRepo);
        const canonical = loaded.repo;
        setRepo(canonical);
        let health = await fetchHealth();
        while (health.ready === false) {
          await new Promise((resolve) => window.setTimeout(resolve, 100));
          health = await fetchHealth();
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
  const fidelityValues = Object.values(delta?.fidelity ?? {});
  const semanticFidelityLabel =
    fidelityValues.length === 0
      ? null
      : fidelityValues.every((value) => value === "semantic")
        ? "Semantic"
        : fidelityValues.some((value) => value === "semantic")
          ? "Semantic (partial)"
          : "Syntax-only";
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
      <header className={styles.topbar}>
        <div className={styles.brand}>
          <strong>Topo Code</strong>
          {indexProgress && indexProgress.total > 0 && (() => {
            const pct = Math.min(
              100,
              Math.round((indexProgress.done / indexProgress.total) * 100),
            );
            const secs = (indexProgress.elapsed_ms / 1000).toFixed(1);
            return (
              <span
                style={{
                  marginLeft: 10,
                  display: "inline-flex",
                  flexDirection: "column",
                  gap: 2,
                  fontSize: "0.75rem",
                  fontWeight: 500,
                  color: indexProgress.finished ? "#16a34a" : "#94a3b8",
                  verticalAlign: "middle",
                }}
                title={`${indexProgress.done.toLocaleString()} / ${indexProgress.total.toLocaleString()} files (${secs}s)`}
              >
                <span>
                  {indexProgress.finished
                    ? `Mapped ${indexProgress.total.toLocaleString()} files in ${secs}s`
                    : `Mapping repo · ${pct}%`}
                </span>
                {!indexProgress.finished && (
                  <span
                    style={{
                      width: 96,
                      height: 2,
                      borderRadius: 1,
                      background: "rgba(148, 163, 184, 0.25)",
                      overflow: "hidden",
                    }}
                  >
                    <span
                      style={{
                        display: "block",
                        height: "100%",
                        width: `${pct}%`,
                        background: "#38bdf8",
                        transition: "width 150ms ease-out",
                      }}
                    />
                  </span>
                )}
              </span>
            );
          })()}
          {semanticFidelityLabel && (
            <span
              title={Object.entries(delta?.fidelity ?? {})
                .map(([lang, fidelity]) => `${lang}: ${fidelity}`)
                .join(", ")}
              style={{
                marginLeft: 10,
                fontSize: "0.72rem",
                fontWeight: 600,
                padding: "2px 7px",
                borderRadius: 999,
                border:
                  semanticFidelityLabel === "Syntax-only"
                    ? "1px solid rgba(148, 163, 184, 0.4)"
                    : "1px solid rgba(34, 197, 94, 0.45)",
                color:
                  semanticFidelityLabel === "Syntax-only" ? "#94a3b8" : "#4ade80",
              }}
            >
              {semanticFidelityLabel}
            </span>
          )}
        </div>

        <div className={styles.controls}>
          <RepoPicker
            repo={repo}
            loading={loading}
            onApply={handleApplyRepo}
            onError={(message) => setError(message)}
          />

          <Button
            variant={showSettingsModal ? "active" : "default"}
            onClick={() => setShowSettingsModal(true)}
            title="App, Model & Search Settings"
          >
            Settings
          </Button>
        </div>
      </header>

      {error && <ErrorBanner variant="strip">{error}</ErrorBanner>}

      {missingPackLanguages.length > 0 && repo && (
        <div
          style={{
            display: "flex",
            alignItems: "center",
            gap: 10,
            padding: "4px 12px",
            fontSize: "0.78rem",
            background: "rgba(148, 163, 184, 0.08)",
            borderBottom: "1px solid rgba(148, 163, 184, 0.16)",
          }}
        >
          <span>
            Semantic indexing is not available for {missingPackLanguages.join(", ")}
            {" "}— using Tree-sitter syntax fidelity.
          </span>
          <Button variant="link" onClick={() => setShowSettingsModal(true)}>
            Open Language Packs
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
              Install optional Language Packs for compiler-grade semantic resolution.
              Tree-sitter structural analysis works out of the box for every repository.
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
                  borderRadius: 8,
                  border: "1px solid rgba(148, 163, 184, 0.25)",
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
