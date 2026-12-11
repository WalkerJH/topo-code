import React, { useCallback, useDeferredValue, useEffect, useRef, useState } from "react";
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
import {
  fetchBranches,
  fetchDelta,
  fetchFileLines,
  fetchHealth,
  fetchNeighborhood,
} from "./client";

export const App: React.FC = () => {
  const [repo, setRepo] = useState(".");
  const [branches, setBranches] = useState<string[]>(["HEAD"]);
  const [base, setBase] = useState("HEAD");
  const [delta, setDelta] = useState<SystemDelta | null>(null);
  const [mode, setMode] = useState<SidebarMode>("flow");
  const deferredMode = useDeferredValue(mode);
  const [selection, setSelection] = useState<Selection>(null);
  const [focusedClusterId, setFocusedClusterId] = useState<string | null>(null);
  const [scrollTarget, setScrollTarget] = useState<ScrollTarget | null>(null);
  const scrollSeqRef = useRef(0);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const [neighborhood, setNeighborhood] = useState<NeighborhoodResponse | null>(
    null,
  );
  const [neighborLoading, setNeighborLoading] = useState(false);

  const nextSeq = () => {
    scrollSeqRef.current += 1;
    return scrollSeqRef.current;
  };

  const loadDelta = useCallback(async (targetRepo: string, targetBase: string) => {
    setLoading(true);
    setError(null);
    setNeighborhood(null);
    setFocusedClusterId(null);
    setScrollTarget(null);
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

  useEffect(() => {
    fetchHealth()
      .then((h) => {
        const initialRepo = h.default_repo || ".";
        setRepo(initialRepo);
        return loadDelta(initialRepo, "HEAD");
      })
      .catch(() => loadDelta(".", "HEAD"));
  }, [loadDelta]);

  const handleSelect = (sel: Selection) => {
    setSelection(sel);
    setNeighborhood(null);
    if (!sel) return;
    if (sel.type === "node") {
      // If focused on a single flow that doesn't contain this node, clear focus so we can scroll to it
      if (mode === "flow" && focusedClusterId && delta) {
        const cluster = delta.clusters.find((c) => c.id === focusedClusterId);
        if (cluster && !cluster.node_ids.includes(sel.id)) {
          setFocusedClusterId(null);
        }
      }
      setScrollTarget({ type: "node", id: sel.id, seq: nextSeq() });
    } else if (sel.type === "file") {
      setScrollTarget({ type: "file", file: sel.file, seq: nextSeq() });
    } else if (sel.type === "unmapped") {
      if (mode === "flow") setFocusedClusterId(null);
      setScrollTarget({ type: "unmapped", file: sel.file, seq: nextSeq() });
    }
  };

  const handleSelectFlow = (clusterId: string | null) => {
    setFocusedClusterId(clusterId);
    setNeighborhood(null);
    if (clusterId === null) {
      setScrollTarget({ type: "top", seq: nextSeq() });
    } else {
      setScrollTarget({ type: "flow", clusterId, seq: nextSeq() });
    }
  };

  const handleJumpToNode = (nodeId: string) => {
    setSelection({ type: "node", id: nodeId });
    if (focusedClusterId && delta) {
      const cluster = delta.clusters.find((c) => c.id === focusedClusterId);
      if (cluster && !cluster.node_ids.includes(nodeId)) {
        setFocusedClusterId(null);
      }
    }
    setScrollTarget({ type: "node", id: nodeId, seq: nextSeq() });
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

  return (
    <div className={styles.app}>
      <header className={styles.topbar}>
        <div className={styles.brand}>
          <strong>Topo Code</strong>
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
        </form>
      </header>

      {error && <div className={styles.error}>{error}</div>}

      <div className={styles.workspace}>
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
              focusedClusterId={focusedClusterId}
              onSelect={handleSelect}
              onSelectFlow={handleSelectFlow}
            />
            {deferredMode === "flow" ? (
              <ClusterView
                delta={delta}
                focusedClusterId={focusedClusterId}
                scrollTarget={scrollTarget}
                onClearFocus={() => handleSelectFlow(null)}
                onJumpToNode={handleJumpToNode}
                onOpenNeighborhood={handleOpenNeighborhood}
                onLoadContext={handleLoadContext}
              />
            ) : (
              <ModuleView
                delta={delta}
                scrollTarget={scrollTarget}
                onJumpToNode={handleJumpToNode}
                onOpenNeighborhood={handleOpenNeighborhood}
                onLoadContext={handleLoadContext}
              />
            )}
            <NeighborhoodDrawer
              neighborhood={neighborhood}
              loading={neighborLoading}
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
  );
};
