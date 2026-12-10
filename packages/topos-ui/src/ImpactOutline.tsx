import React, { useState } from "react";
import type { NodeDelta, RawFileDiff, SystemDelta } from "./types";

export type Selection =
  | { type: "node"; id: string }
  | { type: "unmapped"; file: string }
  | null;

interface ImpactOutlineProps {
  delta: SystemDelta;
  selection: Selection;
  onSelect: (sel: Selection) => void;
}

export const ImpactOutline: React.FC<ImpactOutlineProps> = ({
  delta,
  selection,
  onSelect,
}) => {
  const [showMechanical, setShowMechanical] = useState(false);

  const nodeById = new Map<string, NodeDelta>(delta.nodes.map((n) => [n.id, n]));
  const importEdges = delta.edges.filter(
    (e) => e.kind === "imports" && e.change !== "unchanged_impacted",
  );

  const substantiveClusters = delta.clusters.filter(
    (c) => c.category === "boundary" || c.category === "logic",
  );
  const mechanicalClusters = delta.clusters.filter(
    (c) => c.category === "mechanical",
  );

  return (
    <aside className="topos-sidebar">
      {importEdges.length > 0 && (
        <section className="topos-section">
          <div className="topos-section-title">
            Topology Edges ({importEdges.length})
          </div>
          <ul className="topos-edge-list">
            {importEdges.slice(0, 12).map((e, idx) => (
              <li key={idx} className={`topos-edge-item edge-${e.change}`}>
                <span className="edge-sign">
                  {e.change === "added" ? "+" : "-"}
                </span>
                <span className="edge-text" title={`${e.from} -> ${e.to}`}>
                  {stripPrefix(e.from)} → {stripPrefix(e.to)}
                </span>
              </li>
            ))}
            {importEdges.length > 12 && (
              <li className="topos-muted">
                +{importEdges.length - 12} more import edges
              </li>
            )}
          </ul>
        </section>
      )}

      {substantiveClusters.map((cluster) => (
        <section key={cluster.id} className="topos-section">
          <div className="topos-section-title">
            <span className={`badge badge-${cluster.category}`}>
              {cluster.category}
            </span>
            <span>
              {cluster.id} · {cluster.stats.changed_nodes} nodes
            </span>
            {cluster.stats.impacted_unchanged_callers > 0 && (
              <span className="badge badge-impact">
                {cluster.stats.impacted_unchanged_callers} callers
              </span>
            )}
          </div>
          <ul className="topos-node-list">
            {cluster.node_ids.map((nid) => {
              const node = nodeById.get(nid);
              if (!node) return null;
              const active =
                selection?.type === "node" && selection.id === node.id;
              return (
                <li key={node.id}>
                  <button
                    className={`topos-node-btn ${active ? "active" : ""}`}
                    onClick={() => onSelect({ type: "node", id: node.id })}
                  >
                    <span className="node-handle">{node.handle}</span>
                    <span className="node-name">{node.qualified_name}</span>
                    <span className="node-op-tag">
                      {node.ops[0] ?? "changed"}
                    </span>
                  </button>
                </li>
              );
            })}
          </ul>
        </section>
      ))}

      {mechanicalClusters.length > 0 && (
        <section className="topos-section">
          <button
            className="topos-collapse-toggle"
            onClick={() => setShowMechanical((v) => !v)}
          >
            <span>{showMechanical ? "▾" : "▸"} Mechanical &amp; Cosmetic</span>
            <span className="topos-muted">
              (
              {mechanicalClusters.reduce(
                (acc, c) => acc + c.node_ids.length,
                0,
              )}{" "}
              collapsed)
            </span>
          </button>
          {showMechanical && (
            <ul className="topos-node-list">
              {mechanicalClusters.flatMap((c) =>
                c.node_ids.map((nid) => {
                  const node = nodeById.get(nid);
                  if (!node) return null;
                  const active =
                    selection?.type === "node" && selection.id === node.id;
                  return (
                    <li key={node.id}>
                      <button
                        className={`topos-node-btn ${active ? "active" : ""}`}
                        onClick={() => onSelect({ type: "node", id: node.id })}
                      >
                        <span className="node-handle">{node.handle}</span>
                        <span className="node-name">{node.qualified_name}</span>
                        <span className="node-op-tag">
                          {node.ops.join(", ")}
                        </span>
                      </button>
                    </li>
                  );
                }),
              )}
            </ul>
          )}
        </section>
      )}

      {delta.unmapped_hunks.length > 0 && (
        <section className="topos-section">
          <div className="topos-section-title">
            Unmapped ({delta.unmapped_hunks.length})
          </div>
          <ul className="topos-node-list">
            {delta.unmapped_hunks.map((raw: RawFileDiff) => {
              const active =
                selection?.type === "unmapped" && selection.file === raw.file;
              return (
                <li key={`${raw.file}:${raw.reason}`}>
                  <button
                    className={`topos-node-btn ${active ? "active" : ""}`}
                    onClick={() =>
                      onSelect({ type: "unmapped", file: raw.file })
                    }
                  >
                    <span className="node-name">{raw.file}</span>
                    <span className="node-op-tag">
                      +{raw.added_lines}/-{raw.removed_lines}
                    </span>
                  </button>
                </li>
              );
            })}
          </ul>
        </section>
      )}
    </aside>
  );
};

function stripPrefix(id: string): string {
  return id.replace(/^(mod:|sym:|file:)/, "");
}
