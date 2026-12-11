import React from "react";
import styles from "./NeighborhoodDrawer.module.css";
import shared from "./shared.module.css";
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
    <aside className={styles.drawer}>
      <div className={styles.header}>
        <div>
          <strong>Callers</strong>
        </div>
        <button className={`${shared.btn} ${shared.btnGhost} ${shared.btnXs}`} onClick={onClose}>
          Close
        </button>
      </div>

      {loading && <div className={styles.muted}>Loading callers…</div>}

      {!loading && neighborhood && callers.length === 0 && (
        <div className={styles.muted}>
          No static callers found in delta or repo index.
        </div>
      )}

      {!loading &&
        neighborhood &&
        callers.map((n, idx) => (
          <div key={idx} className={styles.card}>
            <div className={styles.meta}>
              <strong>{n.qualified_name}</strong>
              <span className={shared.pill}>{n.resolution}</span>
            </div>
            <div className={shared.filepath}>
              {n.file}
              {n.span ? `:${n.span.start_line}-${n.span.end_line}` : ""}
            </div>
            {n.snippet && <pre className={shared.codeBlock}>{n.snippet}</pre>}
          </div>
        ))}
    </aside>
  );
};
