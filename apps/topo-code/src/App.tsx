import React, { useCallback, useEffect, useMemo, useState } from "react";
import {
  DiffPane,
  ImpactOutline,
  NeighborhoodDrawer,
  type NeighborhoodResponse,
  type Selection,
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
  const [selection, setSelection] = useState<Selection>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const [neighborhood, setNeighborhood] = useState<NeighborhoodResponse | null>(
    null,
  );
  const [neighborLoading, setNeighborLoading] = useState(false);

  const loadDelta = useCallback(async (targetRepo: string, targetBase: string) => {
    setLoading(true);
    setError(null);
    setNeighborhood(null);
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

  const selectedNode = useMemo(() => {
    if (!delta || selection?.type !== "node") return null;
    return delta.nodes.find((n) => n.id === selection.id) ?? null;
  }, [delta, selection]);

  const selectedUnmapped = useMemo(() => {
    if (!delta || selection?.type !== "unmapped") return null;
    return delta.unmapped_hunks.find((u) => u.file === selection.file) ?? null;
  }, [delta, selection]);

  const impactedCallerCount = useMemo(() => {
    if (!delta || !selectedNode) return 0;
    return delta.edges.filter(
      (e) => e.to === selectedNode.id && e.change === "unchanged_impacted",
    ).length;
  }, [delta, selectedNode]);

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
              selection={selection}
              onSelect={(sel) => {
                setSelection(sel);
                setNeighborhood(null);
              }}
            />
            <DiffPane
              node={selectedNode}
              unmapped={selectedUnmapped}
              impactedCallerCount={impactedCallerCount}
              onOpenNeighborhood={handleOpenNeighborhood}
            />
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
