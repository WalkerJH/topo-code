import React from "react";
import styles from "./NeighborhoodDrawer.module.css";
import shared from "./shared.module.css";
import type { NeighborEntry, NeighborhoodResponse } from "./types";

interface NeighborhoodDrawerProps {
  neighborhood: NeighborhoodResponse | null;
  loading: boolean;
  changedNodeIds?: Set<string>;
  onJumpToNode?: (nodeId: string) => void;
  onInspectNeighbor?: (nodeId: string) => void;
  onClose: () => void;
}

export const NeighborhoodDrawer: React.FC<NeighborhoodDrawerProps> = ({
  neighborhood,
  loading,
  changedNodeIds,
  onJumpToNode,
  onInspectNeighbor,
  onClose,
}) => {
  if (!neighborhood && !loading) return null;

  const callers =
    neighborhood?.neighbors.filter((n) => n.direction === "caller") ?? [];
  const callees =
    neighborhood?.neighbors.filter((n) => n.direction === "callee") ?? [];

  const renderCard = (n: NeighborEntry, idx: number) => {
    const canJump = Boolean(
      onJumpToNode && (!changedNodeIds || changedNodeIds.has(n.id)),
    );
    const canInspect = Boolean(onInspectNeighbor);
    const handleNameClick = canJump
      ? () => onJumpToNode!(n.id)
      : canInspect
        ? () => onInspectNeighbor!(n.id)
        : undefined;

    return (
      <div key={`${n.direction}-${n.id}-${idx}`} className={styles.card}>
        <div className={styles.meta}>
          {handleNameClick ? (
            <button
              type="button"
              className={styles.nameBtn}
              onClick={handleNameClick}
              title={
                canJump
                  ? `Jump to ${n.qualified_name} in diff`
                  : `Inspect neighbors of ${n.qualified_name}`
              }
            >
              {n.qualified_name}
            </button>
          ) : (
            <strong>{n.qualified_name}</strong>
          )}
          <span className={shared.pill}>{n.resolution}</span>
          <span className={shared.pill}>{n.edge_kind}</span>
        </div>
        <div className={shared.filepath}>
          {n.file}
          {n.span ? `:${n.span.start_line}-${n.span.end_line}` : ""}
        </div>
        {n.snippet && <pre className={shared.codeBlock}>{n.snippet}</pre>}
        {(canJump || canInspect) && (
          <div className={styles.actions}>
            {canJump && (
              <button
                type="button"
                className={`${shared.btn} ${shared.btnSecondary} ${shared.btnXs}`}
                onClick={() => onJumpToNode!(n.id)}
              >
                Jump to diff ↗
              </button>
            )}
            {canInspect && (
              <button
                type="button"
                className={`${shared.btn} ${shared.btnGhost} ${shared.btnXs}`}
                onClick={() => onInspectNeighbor!(n.id)}
              >
                Neighbors →
              </button>
            )}
          </div>
        )}
      </div>
    );
  };

  return (
    <aside className={styles.drawer}>
      <div className={styles.header}>
        <div className={styles.headerTitle}>
          <strong>Neighbors</strong>
          {neighborhood && (
            <span className={shared.pill}>
              {callers.length} {callers.length === 1 ? "caller" : "callers"} ·{" "}
              {callees.length} {callees.length === 1 ? "callee" : "callees"}
            </span>
          )}
        </div>
        <button className={`${shared.btn} ${shared.btnGhost} ${shared.btnXs}`} onClick={onClose}>
          Close
        </button>
      </div>

      {loading && <div className={styles.muted}>Loading neighbors…</div>}

      {!loading && neighborhood && callers.length === 0 && callees.length === 0 && (
        <div className={styles.muted}>No callers or callees found.</div>
      )}

      {!loading && callers.length > 0 && (
        <div className={styles.section}>
          <div className={styles.sectionLabel}>Callers ({callers.length})</div>
          {callers.map(renderCard)}
        </div>
      )}

      {!loading && callees.length > 0 && (
        <div className={styles.section}>
          <div className={styles.sectionLabel}>Callees ({callees.length})</div>
          {callees.map(renderCard)}
        </div>
      )}
    </aside>
  );
};
