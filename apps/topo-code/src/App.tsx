import React, { useCallback, useEffect, useRef, useState } from "react";
import {
  FlowNarrativePane,
  ImpactOutline,
  ModuleNarrativePane,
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
  fetchHealth,
  fetchNeighborhood,
} from "./client";

export const App: React.FC = () => {
  const [repo, setRepo] = useState(".");
  const [branches, setBranches] = useState<string[]>(["HEAD"]);
  const [base, setBase] = useState("HEAD");
  const [delta, setDelta] = useState<SystemDelta | null>(null);
  const [mode, setMode] = useState<SidebarMode>("flow");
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

  return (
    <div className="topos-app">
      <header className="topos-topbar">
        <div className="topos-brand">
          <strong>Topo Code</strong>
          <span className="topos-muted">System Delta Inspector</span>
        </div>

        <form
          className="topos-controls"
          onSubmit={(e) => {
            e.preventDefault();
            loadDelta(repo, base);
          }}
        >
          <label className="control-label">
            Repo
            <input
              className="input repo-input"
              value={repo}
              onChange={(e) => setRepo(e.target.value)}
              placeholder="/path/to/git/repo"
            />
          </label>

          <label className="control-label">
            Base
            <select
              className="input"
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

          <button className="btn btn-primary" type="submit" disabled={loading}>
            {loading ? "Loading…" : "Refresh"}
          </button>
        </form>
      </header>

      {error && <div className="topos-error">{error}</div>}

      <div className="topos-workspace">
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
            {mode === "flow" ? (
              <FlowNarrativePane
                delta={delta}
                focusedClusterId={focusedClusterId}
                scrollTarget={scrollTarget}
                onClearFocus={() => handleSelectFlow(null)}
                onJumpToNode={handleJumpToNode}
                onOpenNeighborhood={handleOpenNeighborhood}
              />
            ) : (
              <ModuleNarrativePane
                delta={delta}
                scrollTarget={scrollTarget}
                onJumpToNode={handleJumpToNode}
                onOpenNeighborhood={handleOpenNeighborhood}
              />
            )}
            <NeighborhoodDrawer
              neighborhood={neighborhood}
              loading={neighborLoading}
              onClose={() => setNeighborhood(null)}
            />
          </>
        ) : (
          <div className="topos-empty">
            {loading ? "Computing System Graph Delta…" : "No repository loaded."}
          </div>
        )}
      </div>
    </div>
  );
};
