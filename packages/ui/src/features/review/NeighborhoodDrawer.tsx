import { ArrowRight, ArrowUpRight } from "lucide-react";
import type React from "react";
import { Button } from "../../primitives/Button";
import { CodeBlock } from "../../primitives/CodeBlock";
import { Pill } from "../../primitives/Pill";
import shared from "../../shared.module.css";
import { ICON_SIZE } from "../../tokens";
import type { NeighborEntry, NeighborhoodResponse } from "../../types";
import styles from "./NeighborhoodDrawer.module.css";

interface NeighborhoodDrawerProps {
  neighborhood: NeighborhoodResponse | null;
  loading: boolean;
  changedSymbolIds?: Set<string>;
  onJumpToSymbol?: (symbolId: string) => void;
  onInspectNeighbor?: (symbolId: string) => void;
  onClose: () => void;
}

export const NeighborhoodDrawer: React.FC<NeighborhoodDrawerProps> = ({
  neighborhood,
  loading,
  changedSymbolIds,
  onJumpToSymbol,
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
      onJumpToSymbol && (!changedSymbolIds || changedSymbolIds.has(n.id)),
    );
    const canInspect = Boolean(onInspectNeighbor);
    const handleJump =
      canJump && onJumpToSymbol ? () => onJumpToSymbol(n.id) : undefined;
    const handleInspect = onInspectNeighbor
      ? () => onInspectNeighbor(n.id)
      : undefined;
    const handleNameClick = handleJump ?? handleInspect;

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
            {handleJump && (
              <Button size="xs" className={styles.iconBtn} onClick={handleJump}>
                Jump to diff
                <ArrowUpRight size={ICON_SIZE.md} aria-hidden="true" />
              </Button>
            )}
            {handleInspect && (
              <Button
                size="xs"
                variant="ghost"
                className={styles.iconBtn}
                onClick={handleInspect}
              >
                Neighbors
                <ArrowRight size={ICON_SIZE.md} aria-hidden="true" />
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
            <Pill className={styles.countsPill}>
              <span>
                {callers.length} {callers.length === 1 ? "caller" : "callers"}
              </span>
              <span>
                {callees.length} {callees.length === 1 ? "callee" : "callees"}
              </span>
            </Pill>
          )}
        </div>
        <Button size="xs" variant="ghost" onClick={onClose}>
          Close
        </Button>
      </div>

      {loading && <div className={styles.muted}>Loading neighbors…</div>}

      {!loading &&
        neighborhood &&
        callers.length === 0 &&
        callees.length === 0 && (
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
