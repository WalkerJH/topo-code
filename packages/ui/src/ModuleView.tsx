import { ChevronsDownUp, ChevronsUpDown } from "lucide-react";
import React, {
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import {
  ChapterSection,
  FileStepBlock,
  type ScrollTarget,
  UnmappedCard,
  type ViewDensity,
} from "./ClusterView";
import type { LoadContextFn } from "./DiffPane";
import {
  buildModuleNarrative,
  fileAnchorId,
  nodeAnchorId,
  sumLineDeltas,
  unmappedAnchorId,
} from "./flowLayout";
import styles from "./Narrative.module.css";
import { Button } from "./primitives/Button";
import { EmptyState } from "./primitives/EmptyState";
import shared from "./shared.module.css";
import { ICON_SIZE } from "./tokens";
import type { SystemDelta } from "./types";

interface ModuleViewProps {
  delta: SystemDelta;
  scrollTarget: ScrollTarget | null;
  onJumpToNode: (nodeId: string) => void;
  onOpenNeighborhood: (nodeId: string) => void;
  onLoadContext?: LoadContextFn;
  /** Incremented only on explicit loads (not background refreshes) to trigger a scroll reset. */
  scrollResetSignal?: number;
}

const ANCHOR_PREFIX = "module-";

export const ModuleView: React.FC<ModuleViewProps> = React.memo(
  function ModuleView({
    delta,
    scrollTarget,
    onJumpToNode,
    onOpenNeighborhood,
    onLoadContext,
    scrollResetSignal = 0,
  }) {
    const [density, setDensity] = useState<ViewDensity>("code");
    const [expandedNodes, setExpandedNodes] = useState<Record<string, boolean>>(
      {},
    );
    const [highlightedId, setHighlightedId] = useState<string | null>(null);
    const [prevScrollResetSignal, setPrevScrollResetSignal] =
      useState(scrollResetSignal);
    const [prevScrollTarget, setPrevScrollTarget] =
      useState<ScrollTarget | null>(scrollTarget);
    const containerRef = useRef<HTMLElement | null>(null);

    const modDoc = useMemo(() => buildModuleNarrative(delta), [delta]);

    // Reset local UI state when the delta identity changes
    if (scrollResetSignal !== prevScrollResetSignal) {
      setPrevScrollResetSignal(scrollResetSignal);
      setExpandedNodes({});
      setHighlightedId(null);
    }

    // Auto-expand and highlight when sidebar or jump chip requests a target
    if (scrollTarget !== prevScrollTarget) {
      setPrevScrollTarget(scrollTarget);
      if (scrollTarget) {
        if (scrollTarget.type === "node") {
          setExpandedNodes((prev) => ({ ...prev, [scrollTarget.id]: true }));
          setHighlightedId(scrollTarget.id);
        } else if (scrollTarget.type !== "top") {
          setHighlightedId(null);
        }
      }
    }

    // Reset scroll position only on explicit loads (not background refreshes)
    useLayoutEffect(() => {
      // scrollResetSignal is an explicit trigger, not read directly.
      void scrollResetSignal;
      if (containerRef.current) {
        containerRef.current.scrollTop = 0;
      }
    }, [scrollResetSignal]);

    useEffect(() => {
      if (!scrollTarget) return;

      if (scrollTarget.type === "top") {
        containerRef.current?.scrollTo({ top: 0, behavior: "smooth" });
        return;
      }

      let anchorId: string | null = null;
      if (scrollTarget.type === "node") {
        anchorId = nodeAnchorId(scrollTarget.id);
      } else if (scrollTarget.type === "file") {
        anchorId = fileAnchorId(scrollTarget.file);
      } else if (scrollTarget.type === "unmapped") {
        anchorId = unmappedAnchorId(scrollTarget.file);
      }

      if (!anchorId) return;
      const targetAnchor = `${ANCHOR_PREFIX}${anchorId}`;

      const escaped =
        typeof CSS !== "undefined" && typeof CSS.escape === "function"
          ? CSS.escape(targetAnchor)
          : targetAnchor.replace(/["\\]/g, "\\$&");
      const el =
        containerRef.current?.querySelector<HTMLElement>(`[id="${escaped}"]`) ??
        document.getElementById(targetAnchor);
      if (el) {
        el.scrollIntoView({ behavior: "smooth", block: "start" });
      }

      if (scrollTarget.type !== "node") return;

      const clearHighlight = window.setTimeout(() => {
        setHighlightedId(null);
      }, 1600);

      return () => {
        window.clearTimeout(clearHighlight);
      };
    }, [scrollTarget]);

    const toggleNode = (id: string, currentlyExpanded: boolean) =>
      setExpandedNodes((prev) => ({ ...prev, [id]: !currentlyExpanded }));

    const isEmpty =
      modDoc.packages.length === 0 && delta.unmapped_hunks.length === 0;

    return (
      <main
        className={`${shared.main} ${styles.narrativeMain}`}
        ref={containerRef}
      >
        <div className={styles.toolbar}>
          <div className={styles.toolbarRight}>
            <span className={styles.scopeTitle}>
              <span className={styles.stats}>
                {modDoc.packages.length}{" "}
                {modDoc.packages.length === 1 ? "package" : "packages"} ·{" "}
                {modDoc.totalFiles} files · {modDoc.totalChangedNodes} symbols
                {(modDoc.totalLineDelta.added > 0 ||
                  modDoc.totalLineDelta.removed > 0) && (
                  <>
                    ·{" "}
                    <span className={styles.deltaAdd}>
                      +{modDoc.totalLineDelta.added}
                    </span>{" "}
                    <span className={styles.deltaDel}>
                      -{modDoc.totalLineDelta.removed}
                    </span>
                  </>
                )}
              </span>
            </span>
            <div className={styles.densityButtons}>
              <Button
                onClick={() => {
                  setDensity("code");
                  setExpandedNodes({});
                }}
                title="Expand all symbols"
                aria-label="Expand all symbols"
              >
                <ChevronsUpDown size={ICON_SIZE.sm} aria-hidden="true" />
              </Button>
              <Button
                onClick={() => {
                  setDensity("skim");
                  setExpandedNodes({});
                }}
                title="Collapse all symbols"
                aria-label="Collapse all symbols"
              >
                <ChevronsDownUp size={ICON_SIZE.sm} aria-hidden="true" />
              </Button>
            </div>
          </div>
        </div>

        {isEmpty ? (
          <EmptyState className={styles.emptyState}>
            <p>No changes detected.</p>
          </EmptyState>
        ) : (
          <div className={styles.stream}>
            {modDoc.packages.map((pkg) => (
              <ChapterSection
                key={pkg.name}
                tone="primary"
                title={
                  <span className={styles.flowTitlePrimary}>{pkg.name}</span>
                }
                meta={`${pkg.files.length} ${pkg.files.length === 1 ? "file" : "files"} · ${pkg.files.reduce((sum, f) => sum + f.steps.length, 0)} symbols`}
                lineDelta={sumLineDeltas(pkg.files.map((f) => f.lineDelta))}
              >
                {pkg.files.map((fileGroup) => (
                  <FileStepBlock
                    key={fileGroup.file}
                    id={`${ANCHOR_PREFIX}${fileAnchorId(fileGroup.file)}`}
                    anchorPrefix={ANCHOR_PREFIX}
                    file={fileGroup.file}
                    shortFile={fileGroup.shortFile}
                    allCreated={fileGroup.allCreated}
                    steps={fileGroup.steps}
                    signals={fileGroup.signals}
                    lineDelta={fileGroup.lineDelta}
                    density={density}
                    expandedNodes={expandedNodes}
                    highlightedId={highlightedId}
                    contextCallerCountByNode={modDoc.contextCallerCountByNode}
                    onToggleNode={toggleNode}
                    onJumpToNode={onJumpToNode}
                    onOpenNeighborhood={onOpenNeighborhood}
                    onLoadContext={onLoadContext}
                  />
                ))}
              </ChapterSection>
            ))}

            {delta.unmapped_hunks.length > 0 && (
              <ChapterSection
                tone="muted"
                title="Unmapped Files"
                meta={`${delta.unmapped_hunks.length} ${delta.unmapped_hunks.length === 1 ? "file" : "files"}`}
              >
                {delta.unmapped_hunks.map((raw) => (
                  <UnmappedCard
                    key={`${raw.file}:${raw.reason}`}
                    raw={raw}
                    defaultCollapsed={density === "skim"}
                    anchorPrefix={ANCHOR_PREFIX}
                  />
                ))}
              </ChapterSection>
            )}
          </div>
        )}
      </main>
    );
  },
);
