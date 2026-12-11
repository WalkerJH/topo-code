import React, { useEffect, useMemo, useRef, useState } from "react";
import {
  FileStepBlock,
  UnmappedCard,
  type NarrativeDensity,
  type ScrollTarget,
} from "./FlowNarrativePane";
import {
  buildModuleNarrative,
  fileAnchorId,
  nodeAnchorId,
  unmappedAnchorId,
} from "./flowLayout";
import type { SystemDelta } from "./types";

interface ModuleNarrativePaneProps {
  delta: SystemDelta;
  scrollTarget: ScrollTarget | null;
  onJumpToNode: (nodeId: string) => void;
  onOpenNeighborhood: (nodeId: string) => void;
}

export const ModuleNarrativePane: React.FC<ModuleNarrativePaneProps> = ({
  delta,
  scrollTarget,
  onJumpToNode,
  onOpenNeighborhood,
}) => {
  const [density, setDensity] = useState<NarrativeDensity>("code");
  const [forceRaw, setForceRaw] = useState(false);
  const [expandedNodes, setExpandedNodes] = useState<Record<string, boolean>>({});
  const [highlightedId, setHighlightedId] = useState<string | null>(null);
  const containerRef = useRef<HTMLElement | null>(null);

  const modDoc = useMemo(() => buildModuleNarrative(delta), [delta]);

  useEffect(() => {
    setExpandedNodes({});
  }, [delta]);

  useEffect(() => {
    if (!scrollTarget) return;

    if (scrollTarget.type === "top") {
      containerRef.current?.scrollTo({ top: 0, behavior: "smooth" });
      return;
    }

    let anchorId: string | null = null;
    if (scrollTarget.type === "node") {
      anchorId = nodeAnchorId(scrollTarget.id);
      setExpandedNodes((prev) => ({ ...prev, [scrollTarget.id]: true }));
      setHighlightedId(scrollTarget.id);
    } else if (scrollTarget.type === "file") {
      anchorId = fileAnchorId(scrollTarget.file);
      setHighlightedId(null);
    } else if (scrollTarget.type === "unmapped") {
      anchorId = unmappedAnchorId(scrollTarget.file);
      setHighlightedId(null);
    }

    if (!anchorId) return;
    const targetAnchor = anchorId;

    const timer = window.setTimeout(() => {
      const el = document.getElementById(targetAnchor);
      if (el) {
        el.scrollIntoView({ behavior: "smooth", block: "start" });
      }
    }, 20);

    const clearHighlight = window.setTimeout(() => {
      setHighlightedId(null);
    }, 1600);

    return () => {
      window.clearTimeout(timer);
      window.clearTimeout(clearHighlight);
    };
  }, [scrollTarget]);

  const toggleNode = (id: string, currentlyExpanded: boolean) =>
    setExpandedNodes((prev) => ({ ...prev, [id]: !currentlyExpanded }));

  const isEmpty =
    modDoc.packages.length === 0 && delta.unmapped_hunks.length === 0;

  if (isEmpty) {
    return (
      <main className="topos-main topos-empty">
        <p>
          No changes detected between {delta.base_ref} and {delta.head_ref}.
        </p>
      </main>
    );
  }

  return (
    <main className="topos-main narrative-main" ref={containerRef}>
      <div className="narrative-toolbar">
        <div className="narrative-toolbar-left">
          <span className="narrative-scope-title">
            <strong>By Module</strong>
            <span className="narrative-stats">
              {modDoc.packages.length}{" "}
              {modDoc.packages.length === 1 ? "package" : "packages"} ·{" "}
              {modDoc.totalChangedNodes} symbols · {modDoc.totalFiles} files
            </span>
          </span>
        </div>

        <div className="narrative-toolbar-right">
          <div
            className="segmented-control"
            role="group"
            aria-label="Reading density"
          >
            <button
              className={`seg-btn ${density === "skim" ? "active" : ""}`}
              onClick={() => {
                setDensity("skim");
                setExpandedNodes({});
              }}
              title="Compact summary rows — scan files and signals fast"
            >
              Skim
            </button>
            <button
              className={`seg-btn ${density === "code" ? "active" : ""}`}
              onClick={() => {
                setDensity("code");
                setExpandedNodes({});
              }}
              title="Inline diffs grouped by file in source order"
            >
              Code
            </button>
          </div>

          <button
            className={`btn btn-sm ${forceRaw ? "btn-active" : "btn-secondary"}`}
            onClick={() => setForceRaw((v) => !v)}
            title="Toggle between structural AST view and raw unified diff"
          >
            {forceRaw ? "Auto View" : "Raw Diff"}
          </button>
        </div>
      </div>

      <div className="narrative-stream">
        {modDoc.packages.map((pkg) => (
          <section key={pkg.name} className="narrative-group-section">
            <div className="narrative-group-heading">
              <span>{pkg.name}</span>
              <span className="narrative-group-hint">
                {pkg.files.length} {pkg.files.length === 1 ? "file" : "files"} ·{" "}
                {pkg.files.reduce((sum, f) => sum + f.steps.length, 0)} symbols
              </span>
            </div>

            {pkg.files.map((fileGroup) => (
              <FileStepBlock
                key={fileGroup.file}
                id={fileAnchorId(fileGroup.file)}
                file={fileGroup.file}
                shortFile={fileGroup.shortFile}
                allCreated={fileGroup.allCreated}
                steps={fileGroup.steps}
                signals={fileGroup.signals}
                lineDelta={fileGroup.lineDelta}
                density={density}
                forceRaw={forceRaw}
                expandedNodes={expandedNodes}
                highlightedId={highlightedId}
                contextCallerCountByNode={modDoc.contextCallerCountByNode}
                onToggleNode={toggleNode}
                onJumpToNode={onJumpToNode}
                onOpenNeighborhood={onOpenNeighborhood}
              />
            ))}
          </section>
        ))}

        {delta.unmapped_hunks.length > 0 && (
          <section className="narrative-group-section">
            <div className="narrative-group-heading">
              <span>Unmapped Files</span>
              <span className="narrative-group-hint">
                non-code, config, or top-level changes
              </span>
            </div>
            {delta.unmapped_hunks.map((raw) => (
              <UnmappedCard
                key={`${raw.file}:${raw.reason}`}
                raw={raw}
                defaultCollapsed={density === "skim"}
              />
            ))}
          </section>
        )}
      </div>
    </main>
  );
};
