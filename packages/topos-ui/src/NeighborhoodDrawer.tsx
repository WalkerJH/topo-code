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

  return (
    <aside className="topos-drawer">
      <div className="drawer-header">
        <div>
          <strong>Neighborhood</strong>
          {neighborhood && (
            <span className="topos-muted"> ({neighborhood.target_handle})</span>
          )}
        </div>
        <button className="btn btn-secondary" onClick={onClose}>
          Close
        </button>
      </div>

      {loading && <div className="topos-muted">Loading neighbors…</div>}

      {!loading && neighborhood && neighborhood.neighbors.length === 0 && (
        <div className="topos-muted">
          No static callers or callees found in delta or repo index.
        </div>
      )}

      {!loading &&
        neighborhood &&
        neighborhood.neighbors.map((n, idx) => (
          <div key={idx} className="neighbor-card">
            <div className="neighbor-meta">
              <span className={`badge badge-${n.direction}`}>
                {n.direction}
              </span>
              <span className="node-handle">{n.handle}</span>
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
