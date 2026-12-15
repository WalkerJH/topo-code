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
  ClusterView,
  ImpactOutline,
  ModuleView,
  NeighborhoodDrawer,
  type NeighborhoodResponse,
  type ScrollTarget,
  type Selection,
  type SidebarMode,
  type SystemDelta,
} from "@topos/ui";
import { AgentPane } from "./AgentPane";
import { SettingsModal } from "./SettingsModal";
import {
  deleteMappedRepo,
  fetchBranches,
  fetchDelta,
  fetchFileLines,
  fetchAgentState,
  fetchHealth,
  fetchMappedRepos,
  loadRepo,
  fetchNeighborhood,
  pickRepoFolder,
  resetAgent,
  revertAgent,
  sendAgentPrompt,
  stopAgent,
  subscribeDeltaEvents,
  type AgentEvent,
  type IndexProgressEvent,
  type MappedRepoInfo,
} from "./client";

interface MappedReposMenuProps {
  currentRepo: string;
  onSelectRepo: (repoPath: string) => void;
}

function repoBasename(repoKey: string): string {
  const trimmed = repoKey.replace(/[\\/]+$/, "");
  const idx = Math.max(trimmed.lastIndexOf("/"), trimmed.lastIndexOf("\\"));
  return idx >= 0 ? trimmed.slice(idx + 1) || repoKey : repoKey;
}

const MappedReposMenu: React.FC<MappedReposMenuProps> = ({
  currentRepo,
  onSelectRepo,
}) => {
  const [open, setOpen] = useState(false);
  const [items, setItems] = useState<MappedRepoInfo[]>([]);
  const [listLoading, setListLoading] = useState(false);
  const [listError, setListError] = useState<string | null>(null);
  const [deletingKey, setDeletingKey] = useState<string | null>(null);
  const wrapRef = useRef<HTMLDivElement | null>(null);

  const loadRepos = useCallback(async () => {
    setListLoading(true);
    setListError(null);
    try {
      const repos = await fetchMappedRepos();
      setItems(repos);
    } catch (e) {
      setListError(e instanceof Error ? e.message : String(e));
    } finally {
      setListLoading(false);
    }
  }, []);

  useEffect(() => {
    if (!open) return;
    void loadRepos();
  }, [open, loadRepos]);

  useEffect(() => {
    if (!open) return;
    const onMouseDown = (e: MouseEvent) => {
      if (wrapRef.current && !wrapRef.current.contains(e.target as Node)) {
        setOpen(false);
      }
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        setOpen(false);
      }
    };
    document.addEventListener("mousedown", onMouseDown);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("mousedown", onMouseDown);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [open]);

  const handleDelete = async (e: React.MouseEvent, repoKey: string) => {
    e.stopPropagation();
    if (deletingKey) return;
    setDeletingKey(repoKey);
    setListError(null);
    try {
      await deleteMappedRepo(repoKey);
      setItems((prev) => prev.filter((item) => item.repo_key !== repoKey));
    } catch (err) {
      setListError(err instanceof Error ? err.message : String(err));
    } finally {
      setDeletingKey(null);
    }
  };

  return (
    <div className={styles.dropdownWrap} ref={wrapRef}>
      <button
        type="button"
        className={`${styles.btn} ${styles.mappedReposBtn} ${open ? styles.btnActive : ""}`}
        onClick={() => setOpen((v) => !v)}
        aria-haspopup="menu"
        aria-expanded={open}
        title="View or delete repo indexes saved to disk"
      >
        Mapped Repos <span className={styles.caret}>▾</span>
      </button>

      {open && (
        <div className={styles.dropdownMenu} role="menu" aria-label="Mapped Repos">
          {listError && <div className={styles.dropdownError}>{listError}</div>}
          {listLoading && items.length === 0 ? (
            <div className={styles.dropdownEmpty}>Loading…</div>
          ) : items.length === 0 ? (
            <div className={styles.dropdownEmpty}>No mapped repos saved to disk</div>
          ) : (
            <div className={styles.dropdownList}>
              {items.map((item) => {
                const isCurrent = item.repo_key === currentRepo;
                const isDeleting = deletingKey === item.repo_key;
                return (
                  <div
                    key={item.repo_key}
                    role="menuitem"
                    tabIndex={0}
                    className={`${styles.dropdownItem} ${isCurrent ? styles.dropdownItemActive : ""}`}
                    onClick={() => {
                      onSelectRepo(item.repo_key);
                      setOpen(false);
                    }}
                    onKeyDown={(e) => {
                      if (e.key === "Enter" || e.key === " ") {
                        e.preventDefault();
                        onSelectRepo(item.repo_key);
                        setOpen(false);
                      }
                    }}
                    title={item.repo_key}
                  >
                    <div className={styles.dropdownItemInfo}>
                      <div className={styles.dropdownItemHeader}>
                        <span className={styles.dropdownItemName}>
                          {repoBasename(item.repo_key)}
                        </span>
                        <span className={styles.dropdownItemMeta}>
                          {item.file_count.toLocaleString()} files
                          {!item.complete ? " · partial" : ""}
                        </span>
                      </div>
                      <div className={styles.dropdownItemPath}>{item.repo_key}</div>
                    </div>
                    <button
                      type="button"
                      className={styles.dropdownDeleteBtn}
                      disabled={isDeleting}
                      onClick={(e) => void handleDelete(e, item.repo_key)}
                      aria-label={`Delete ${item.repo_key}`}
                      title="Delete saved repo index"
                    >
                      ×
                    </button>
                  </div>
                );
              })}
            </div>
          )}
        </div>
      )}
    </div>
  );
};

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
      <button
        type="button"
        className={styles.btn}
        onClick={() => void handlePick()}
        disabled={loading || picking}
        title="Open folder picker…"
      >
        {picking ? "Picking…" : "Choose Folder"}
      </button>
    </div>
  );
};

export const App: React.FC = () => {
  const [repo, setRepo] = useState(".");
  const [branches, setBranches] = useState<string[]>(["HEAD"]);
  const [base, setBase] = useState("HEAD");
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
  const [pendingSwitchRepo, setPendingSwitchRepo] = useState<string | null>(null);
  const [indexProgress, setIndexProgress] = useState<IndexProgressEvent | null>(null);
  const progressClearTimerRef = useRef<number | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [scrollResetSignal, setScrollResetSignal] = useState(0);

  const [showAgent, setShowAgent] = useState(true);
  const [showSettingsModal, setShowSettingsModal] = useState(false);
  const [injectRepoOutline, setInjectRepoOutline] = useState(true);
  const [settingsVersion, setSettingsVersion] = useState(0);
  const [agentWidth, setAgentWidth] = useState(390);
  const [resizing, setResizing] = useState(false);
  const agentEventListenersRef = useRef<Set<(ev: AgentEvent) => void>>(new Set());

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

  const loadDelta = useCallback(async (targetRepo: string, targetBase: string) => {
    setLoading(true);
    setError(null);
    setNeighborhood(null);
    setIndexProgress(null);
    setHasVisitedModule(false);
    setScrollTargets({ flow: null, module: null });
    setScrollResetSignal((s) => s + 1);
    try {
      const [br, d] = await Promise.all([
        fetchBranches(targetRepo),
        fetchDelta(targetRepo, targetBase),
      ]);
      setBranches(br);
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
  const refreshPendingRef = useRef<{ repo: string; base: string } | null>(null);

  const refreshDelta = useCallback(async (targetRepo: string, targetBase: string) => {
    if (refreshInFlightRef.current) {
      refreshPendingRef.current = { repo: targetRepo, base: targetBase };
      return;
    }
    refreshInFlightRef.current = true;
    try {
      const d = await fetchDelta(targetRepo, targetBase);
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
        void refreshDelta(pending.repo, pending.base);
      }
    }
  }, []);

  useEffect(() => {
    let cancelled = false;
    (async () => {
      try {
        let h = await fetchHealth();
        const initialRepo = h.active_repo || h.repo || h.default_repo || ".";
        if (cancelled) return;
        setRepo(initialRepo);
        while (!cancelled && h.ready === false) {
          await new Promise((resolve) => window.setTimeout(resolve, 100));
          h = await fetchHealth();
        }
        if (!cancelled) {
          await loadDelta(initialRepo, "HEAD");
        }
      } catch {
        if (!cancelled) await loadDelta(".", "HEAD");
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [loadDelta]);

  useEffect(() => {
    return subscribeDeltaEvents(
      () => {
        refreshDelta(repo, base);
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
  }, [repo, base, refreshDelta]);

  useEffect(() => {
    if (!resizing) return;
    const onMove = (e: MouseEvent) => {
      const clamped = Math.max(280, Math.min(680, e.clientX));
      setAgentWidth(clamped);
    };
    const onUp = () => setResizing(false);
    window.addEventListener("mousemove", onMove);
    window.addEventListener("mouseup", onUp);
    return () => {
      window.removeEventListener("mousemove", onMove);
      window.removeEventListener("mouseup", onUp);
    };
  }, [resizing]);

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
      setNeighborLoading(true);
      try {
        const res = await fetchNeighborhood(repo, base, nodeId);
        setNeighborhood(res);
      } catch (e) {
        setError(e instanceof Error ? e.message : String(e));
      } finally {
        setNeighborLoading(false);
      }
    },
    [repo, base],
  );

  const headRef = delta?.head_ref;
  const handleLoadContext = useCallback(
    (file: string, startLine: number, endLine: number) => {
      const gitRef =
        headRef && headRef !== "working-tree" ? headRef : undefined;
      return fetchFileLines(repo, file, startLine, endLine, gitRef);
    },
    [repo, headRef],
  );

  const applyRepoNow = useCallback(
    async (nextRepo: string) => {
      setLoading(true);
      setError(null);
      setNeighborhood(null);
      try {
        const loaded = await loadRepo(nextRepo);
        const canonical = loaded.repo;
        setRepo(canonical);
        setBase("HEAD");
        let health = await fetchHealth();
        while (health.ready === false) {
          await new Promise((resolve) => window.setTimeout(resolve, 100));
          health = await fetchHealth();
        }
        await loadDelta(canonical, "HEAD");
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
          const session = await fetchAgentState();
          if (session?.status === "running") {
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
        </div>

        <div className={styles.controls}>
          <MappedReposMenu currentRepo={repo} onSelectRepo={handleApplyRepo} />
          <RepoPicker
            repo={repo}
            loading={loading}
            onApply={handleApplyRepo}
            onError={(message) => setError(message)}
          />

          <label className={styles.controlLabel}>
            Base
            <select
              className={styles.input}
              value={base}
              onChange={(e) => {
                setBase(e.target.value);
                loadDelta(repo, e.target.value);
              }}
            >
              {branches.map((b) => (
                <option key={b} value={b}>
                  {b}
                </option>
              ))}
            </select>
          </label>

          <button
            className={`${styles.btn} ${styles.btnPrimary}`}
            type="button"
            disabled={loading}
            onClick={() => loadDelta(repo, base)}
          >
            {loading ? "Loading…" : "Refresh"}
          </button>

          <button
            type="button"
            className={`${styles.btn} ${showAgent ? styles.btnActive : ""}`}
            onClick={() => setShowAgent((v) => !v)}
            title="Toggle Agent Session Pane"
          >
            {showAgent ? "Hide Agent" : "Agent"}
          </button>

          <button
            type="button"
            className={`${styles.btn} ${showSettingsModal ? styles.btnActive : ""}`}
            onClick={() => setShowSettingsModal(true)}
            title="App, Model & Search Settings"
          >
            Settings
          </button>
        </div>
      </header>

      {error && <div className={styles.error}>{error}</div>}

      <div className={styles.workspace}>
        {showAgent && (
          <>
            <div className={styles.agentWrap} style={{ width: agentWidth }}>
              <AgentPane
                repo={repo}
                injectRepoOutline={injectRepoOutline}
                settingsVersion={settingsVersion}
                onOpenSettings={() => setShowSettingsModal(true)}
                subscribeAgentEvents={subscribeAgentEvents}
                onSendPrompt={({
                  prompt,
                  model,
                  profileId,
                  apiKey,
                  baseUrl,
                  injectRepoOutline,
                }) =>
                  sendAgentPrompt({
                    repo,
                    model,
                    model_provider_id: profileId,
                    prompt,
                    api_key: apiKey,
                    base_url: baseUrl,
                    inject_repo_outline: injectRepoOutline,
                  })
                }
                onStop={async () => {
                  await stopAgent();
                }}
                onRevert={async () => {
                  await revertAgent();
                  await refreshDelta(repo, base);
                }}
                onReset={resetAgent}
              />
            </div>
            <div
              className={`${styles.resizer} ${resizing ? styles.resizerActive : ""}`}
              onMouseDown={(e) => {
                e.preventDefault();
                setResizing(true);
              }}
              role="separator"
              aria-orientation="vertical"
              aria-label="Resize Agent Pane"
            />
          </>
        )}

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
            <div className={styles.empty}>
              {loading ? "Analyzing changes…" : "No repository loaded."}
            </div>
          )}
        </div>
      </div>

      {pendingSwitchRepo && (
        <div
          className={styles.modalBackdrop}
          role="dialog"
          aria-modal="true"
          aria-label="Switch repository"
        >
          <div className={styles.modal}>
            <h3 className={styles.modalTitle}>Stop running agent and switch repo?</h3>
            <p className={styles.modalBody}>
              An agent turn is running in <code>{repo}</code>. Switching to{" "}
              <code>{pendingSwitchRepo}</code> will stop the in-flight turn and clear
              the active session binding. Persisted session history remains.
            </p>
            <div className={styles.modalActions}>
              <button
                type="button"
                className={styles.btn}
                onClick={() => setPendingSwitchRepo(null)}
              >
                Cancel
              </button>
              <button
                type="button"
                className={`${styles.btn} ${styles.btnPrimary}`}
                onClick={() => void confirmSwitchRepo()}
              >
                Stop agent & switch
              </button>
            </div>
          </div>
        </div>
      )}

      <SettingsModal
        open={showSettingsModal}
        onClose={() => setShowSettingsModal(false)}
        injectRepoOutline={injectRepoOutline}
        onChangeInjectRepoOutline={setInjectRepoOutline}
        onSettingsChanged={() => setSettingsVersion((v) => v + 1)}
      />
    </div>
  );
};
