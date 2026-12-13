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
import {
  fetchBranches,
  fetchDelta,
  fetchFileLines,
  fetchHealth,
  fetchNeighborhood,
  resetAgent,
  revertAgent,
  sendAgentPrompt,
  stopAgent,
  subscribeDeltaEvents,
  type AgentEvent,
} from "./client";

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
  const [liveConnected, setLiveConnected] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [scrollResetSignal, setScrollResetSignal] = useState(0);

  const [showAgent, setShowAgent] = useState(true);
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
    fetchHealth()
      .then((h) => {
        const initialRepo = h.default_repo || ".";
        setRepo(initialRepo);
        return loadDelta(initialRepo, "HEAD");
      })
      .catch(() => loadDelta(".", "HEAD"));
  }, [loadDelta]);

  useEffect(() => {
    return subscribeDeltaEvents(
      () => {
        refreshDelta(repo, base);
      },
      setLiveConnected,
      (ev) => {
        for (const listener of agentEventListenersRef.current) {
          listener(ev);
        }
        if (ev.type === "delta_updated") {
          refreshDelta(repo, base);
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

  const handleJumpToNode = (nodeId: string) => {
    setSelection({ type: "node", id: nodeId });
    const target: ScrollTarget = { type: "node", id: nodeId, seq: nextSeq() };
    setScrollTargets((prev) => ({ ...prev, [mode]: target }));
  };

  const handleOpenNeighborhood = async (nodeId: string) => {
    setNeighborLoading(true);
    try {
      const res = await fetchNeighborhood(repo, base, nodeId);
      setNeighborhood(res);
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setNeighborLoading(false);
    }
  };

  const headRef = delta?.head_ref;
  const handleLoadContext = useCallback(
    (file: string, startLine: number, endLine: number) => {
      const gitRef =
        headRef && headRef !== "working-tree" ? headRef : undefined;
      return fetchFileLines(repo, file, startLine, endLine, gitRef);
    },
    [repo, headRef],
  );

  const activeMode = hasVisitedModule ? mode : deferredMode;
  const showModule = hasVisitedModule || deferredMode === "module";

  return (
    <div className={styles.app}>
      <header className={styles.topbar}>
        <div className={styles.brand}>
          <strong>Topo Code</strong>
          {liveConnected && (
            <span
              style={{
                marginLeft: 8,
                fontSize: 11,
                fontWeight: 600,
                color: "#16a34a",
              }}
              title="Live file-watcher SSE connected"
            >
              ● Live
            </span>
          )}
        </div>

        <form
          className={styles.controls}
          onSubmit={(e) => {
            e.preventDefault();
            loadDelta(repo, base);
          }}
        >
          <label className={styles.controlLabel}>
            Repo
            <input
              className={`${styles.input} ${styles.repoInput}`}
              value={repo}
              onChange={(e) => setRepo(e.target.value)}
              placeholder="/path/to/git/repo"
            />
          </label>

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

          <button className={`${styles.btn} ${styles.btnPrimary}`} type="submit" disabled={loading}>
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
        </form>
      </header>

      {error && <div className={styles.error}>{error}</div>}

      <div className={styles.workspace}>
        {showAgent && (
          <>
            <div className={styles.agentWrap} style={{ width: agentWidth }}>
              <AgentPane
                repo={repo}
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
                    profile_id: profileId,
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
    </div>
  );
};
