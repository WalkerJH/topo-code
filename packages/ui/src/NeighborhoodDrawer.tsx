import React from "react";
import { ArrowRight, ArrowUpRight } from "lucide-react";
import styles from "./NeighborhoodDrawer.module.css";
import shared from "./shared.module.css";
import { Button } from "./primitives/Button";
import { Pill } from "./primitives/Pill";
import { CodeBlock } from "./primitives/CodeBlock";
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
          <Pill>{n.resolution}</Pill>
          <Pill>{n.edge_kind}</Pill>
        </div>
        <div className={shared.filepath}>
          {n.file}
          {n.span ? `:${n.span.start_line}-${n.span.end_line}` : ""}
        </div>
        {n.snippet && <CodeBlock code={n.snippet} />}
        {(canJump || canInspect) && (
          <div className={styles.actions}>
            {canJump && (
              <Button
                size="xs"
                className={styles.iconBtn}
                onClick={() => onJumpToNode!(n.id)}
              >
                Jump to diff
                <ArrowUpRight size={15} aria-hidden="true" />
              </Button>
            )}
            {canInspect && (
              <Button
                size="xs"
                variant="ghost"
                className={styles.iconBtn}
                onClick={() => onInspectNeighbor!(n.id)}
              >
                Neighbors
                <ArrowRight size={15} aria-hidden="true" />
              </Button>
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
            <Pill>
              {callers.length} {callers.length === 1 ? "caller" : "callers"} ·{" "}
              {callees.length} {callees.length === 1 ? "callee" : "callees"}
            </Pill>
          )}
        </div>
        <Button size="xs" variant="ghost" onClick={onClose}>
          Close
        </Button>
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
