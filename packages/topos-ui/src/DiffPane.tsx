import React, { useState } from "react";
import type { NodeDelta, RawFileDiff, StructuralHunk } from "./types";

interface DiffPaneProps {
  node: NodeDelta | null;
  unmapped: RawFileDiff | null;
  impactedCallerCount: number;
  onOpenNeighborhood: (nodeId: string) => void;
}

export const DiffPane: React.FC<DiffPaneProps> = ({
  node,
  unmapped,
  impactedCallerCount,
  onOpenNeighborhood,
}) => {
  const [forceRaw, setForceRaw] = useState(false);

  if (unmapped) {
    return (
      <main className="topos-main">
        <div className="topos-node-header">
          <div>
            <h2>{unmapped.file}</h2>
            <span className="pill">unmapped: {unmapped.reason}</span>
            <span className="pill">
              +{unmapped.added_lines} / -{unmapped.removed_lines}
            </span>
          </div>
        </div>
        <UnifiedDiffBlock diff={unmapped.unified_diff} />
      </main>
    );
  }

  if (!node) {
    return (
      <main className="topos-main topos-empty">
        <p>Select a node from the Impact Outline to inspect its System Delta.</p>
      </main>
    );
  }

  const hasStructural =
    !forceRaw &&
    node.recommended_view === "structural" &&
    (node.structural_hunks?.length ?? 0) > 0;

  const file = node.after_span?.file ?? node.before_span?.file ?? "";

  return (
    <main className="topos-main">
      <div className="topos-node-header">
        <div>
          <div className="topos-node-title-row">
            <span className="node-handle-lg">{node.handle}</span>
            <h2>{node.qualified_name}</h2>
            <span className="pill">{node.visibility}</span>
            <span className="pill">{node.subkind ?? node.kind}</span>
          </div>
          <div className="topos-meta-row">
            <span className="topos-filepath">{file}</span>
            {node.ops.map((op) => (
              <span key={op} className="pill pill-op">
                {op}
              </span>
            ))}
            {node.preservation_ratio !== undefined && (
              <span className="pill pill-metric">
                P={Math.round(node.preservation_ratio * 100)}% · view=
                {node.recommended_view}
              </span>
            )}
          </div>
        </div>

        <div className="topos-header-actions">
          <button
            className="btn btn-secondary"
            onClick={() => onOpenNeighborhood(node.id)}
          >
            Neighbors{" "}
            {impactedCallerCount > 0 ? `(${impactedCallerCount} callers)` : ""}
          </button>
          <button
            className={`btn ${forceRaw ? "btn-active" : "btn-secondary"}`}
            onClick={() => setForceRaw((v) => !v)}
          >
            {forceRaw ? "Auto View" : "Raw Diff"}
          </button>
        </div>
      </div>

      {hasStructural ? (
        <div className="topos-structural-list">
          {node.structural_hunks!.map((hunk, i) => (
            <StructuralHunkCard key={i} hunk={hunk} />
          ))}
        </div>
      ) : (
        <UnifiedDiffBlock diff={node.text_diff ?? "(no text diff available)"} />
      )}
    </main>
  );
};

const StructuralHunkCard: React.FC<{ hunk: StructuralHunk }> = ({ hunk }) => {
  switch (hunk.op) {
    case "wrapper":
      return (
        <div className="hunk-card hunk-wrapper">
          <div className="hunk-label">
            WRAPPED in <code>{hunk.wrapper_kind}</code> (lines{" "}
            {hunk.outer_lines[0]}–{hunk.outer_lines[1]})
          </div>
          <div className="hunk-unchanged-pill">
            Preserved {hunk.preserved_line_count} unchanged lines (before{" "}
            {hunk.preserved_before_lines[0]}–{hunk.preserved_before_lines[1]} →
            after {hunk.preserved_after_lines[0]}–
            {hunk.preserved_after_lines[1]})
          </div>
        </div>
      );
    case "unwrapper":
      return (
        <div className="hunk-card hunk-wrapper">
          <div className="hunk-label">
            UNWRAPPED <code>{hunk.removed_wrapper_kind}</code>
          </div>
          <div className="hunk-unchanged-pill">
            Preserved {hunk.preserved_line_count} unchanged lines
          </div>
        </div>
      );
    case "unchanged_block":
      return (
        <div className="hunk-card hunk-unchanged">
          Unchanged block · {hunk.line_count} lines (before{" "}
          {hunk.before_lines[0]}–{hunk.before_lines[1]} → after{" "}
          {hunk.after_lines[0]}–{hunk.after_lines[1]})
        </div>
      );
    case "inserted":
      return (
        <div className="hunk-card hunk-inserted">
          <div className="hunk-label">
            INSERTED (lines {hunk.after_lines[0]}–{hunk.after_lines[1]})
          </div>
          <pre className="code-block">{hunk.snippet}</pre>
        </div>
      );
    case "deleted":
      return (
        <div className="hunk-card hunk-deleted">
          <div className="hunk-label">
            DELETED (lines {hunk.before_lines[0]}–{hunk.before_lines[1]})
          </div>
          <pre className="code-block">{hunk.snippet}</pre>
        </div>
      );
    case "literal_diff":
      return (
        <div className="hunk-card hunk-literal">
          <div className="hunk-label">
            LITERAL DIFF (<code>{hunk.node_kind}</code>, lines{" "}
            {hunk.after_lines[0]}–{hunk.after_lines[1]})
          </div>
          <pre className="code-block">{hunk.diff}</pre>
        </div>
      );
  }
};

const UnifiedDiffBlock: React.FC<{ diff: string }> = ({ diff }) => {
  const lines = diff.split("\n");
  return (
    <pre className="unified-diff">
      {lines.map((line, i) => {
        let cls = "diff-ctx";
        if (line.startsWith("+") && !line.startsWith("+++")) cls = "diff-add";
        else if (line.startsWith("-") && !line.startsWith("---"))
          cls = "diff-del";
        else if (line.startsWith("@@")) cls = "diff-hunk";
        return (
          <div key={i} className={`diff-line ${cls}`}>
            {line || " "}
          </div>
        );
      })}
    </pre>
  );
};
