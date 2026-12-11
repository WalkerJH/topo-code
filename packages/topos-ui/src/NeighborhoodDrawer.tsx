import React from "react";
import type { NeighborhoodResponse } from "./types";

interface NeighborhoodDrawerProps {
  neighborhood: NeighborhoodResponse | null;
  loading: boolean;
  onClose: () => void;
}

export const NeighborhoodDrawer: React.FC<NeighborhoodDrawerProps> = ({
  neighborhood,
  loading,
  onClose,
}) => {
  if (!neighborhood && !loading) return null;

  const callers =
    neighborhood?.neighbors.filter((n) => n.direction === "caller") ?? [];

  return (
    <aside className="topos-drawer">
      <div className="drawer-header">
        <div>
          <strong>Callers</strong>
        </div>
        <button className="btn btn-ghost btn-xs" onClick={onClose}>
          Close
        </button>
      </div>

      {loading && <div className="topos-muted">Loading callers…</div>}

      {!loading && neighborhood && callers.length === 0 && (
        <div className="topos-muted">
          No static callers found in delta or repo index.
        </div>
      )}

      {!loading &&
        neighborhood &&
        callers.map((n, idx) => (
          <div key={idx} className="neighbor-card">
            <div className="neighbor-meta">
              <strong>{n.qualified_name}</strong>
              <span className="pill">{n.resolution}</span>
            </div>
            <div className="topos-filepath">
              {n.file}
              {n.span ? `:${n.span.start_line}-${n.span.end_line}` : ""}
            </div>
            {n.snippet && <pre className="code-block">{n.snippet}</pre>}
          </div>
        ))}
    </aside>
  );
};
