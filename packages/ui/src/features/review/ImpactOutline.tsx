import { CornerDownRight } from "lucide-react";
import type React from "react";
import { useMemo, useState } from "react";
import { Chevron } from "../../primitives/Chevron";
import { ICON_SIZE } from "../../tokens";
import {
  archetypeLabel,
  type EdgeDelta,
  type FileDiff,
  type GroupArchetype,
  type GroupSummaryState,
  groupTitle,
  type SymbolDelta,
  type SystemDelta,
  symbolFile,
} from "../../types";
import {
  buildFileLayout,
  buildFileStageItems,
  buildGroupDocument,
  buildGroupStageItems,
  compactFileLabel,
  type GroupSectionData,
  type GroupSymbol,
  resolveFileStageIndex,
  resolveGroupStageIndex,
  type Selection,
  treeRelationTooltip,
} from "./groupLayout";
import styles from "./ImpactOutline.module.css";

export type { Selection };

export type SidebarMode = "group" | "file";

interface ImpactOutlineProps {
  delta: SystemDelta;
  mode: SidebarMode;
  onModeChange: (mode: SidebarMode) => void;
  selection: Selection;
  groupSummaries?: Record<string, GroupSummaryState>;
  onSelect: (sel: Selection) => void;
}

export const ImpactOutline: React.FC<ImpactOutlineProps> = ({
  delta,
  mode,
  onModeChange,
  selection,
  groupSummaries,
  onSelect,
}) => {
  const [openTiers, setOpenTiers] = useState<Record<string, boolean>>({
    groups: true,
    shared: true,
    ungrouped: true,
    cosmetic: false,
    files: true,
  });

  const toggleTier = (key: string) =>
    setOpenTiers((prev) => ({ ...prev, [key]: !prev[key] }));

  const doc = useMemo(() => buildGroupDocument(delta), [delta]);
  const fileDoc = useMemo(() => buildFileLayout(delta), [delta]);
  const fileTree = useMemo(() => buildFileTree(delta.symbols), [delta.symbols]);
  const groupStageItems = useMemo(() => buildGroupStageItems(doc), [doc]);
  const fileStageItems = useMemo(
    () => buildFileStageItems(fileDoc, delta.files),
    [fileDoc, delta.files],
  );
  const activeGroupIndex = useMemo(
    () => resolveGroupStageIndex(groupStageItems, doc, selection),
    [groupStageItems, doc, selection],
  );
  const activeFileIndex = useMemo(
    () => resolveFileStageIndex(fileStageItems, delta, selection),
    [fileStageItems, delta, selection],
  );
  const activeGroupItem =
    activeGroupIndex >= 0 ? groupStageItems[activeGroupIndex] : null;
  const activeFileItem =
    activeFileIndex >= 0 ? fileStageItems[activeFileIndex] : null;
  const selectedSymbolId = selection?.type === "symbol" ? selection.id : null;
  const sharedHasSelectedSymbol =
    selectedSymbolId !== null &&
    doc.sharedSymbols.some((s) => s.symbol.id === selectedSymbolId);
  const ungroupedHasSelectedSymbol =
    selectedSymbolId !== null &&
    doc.ungroupedSymbols.some((s) => s.symbol.id === selectedSymbolId);
  const cosmeticHasSelectedSymbol =
    selectedSymbolId !== null &&
    doc.cosmeticSymbols.some((s) => s.id === selectedSymbolId);

  return (
    <aside className={styles.sidebar}>
      <div className={styles.modeBar}>
        <div
          className={styles.modeTrack}
          role="tablist"
          aria-label="Outline mode"
        >
          <button
            type="button"
            role="tab"
            aria-selected={mode === "group"}
            className={`${styles.modeTab} ${mode === "group" ? styles.modeTabActive : ""}`}
            onClick={() => onModeChange("group")}
          >
            By Group
          </button>
          <button
            type="button"
            role="tab"
            aria-selected={mode === "file"}
            className={`${styles.modeTab} ${mode === "file" ? styles.modeTabActive : ""}`}
            onClick={() => onModeChange("file")}
          >
            By File
          </button>
        </div>
      </div>

      {mode === "group" ? (
        <div className={styles.sidebarBody}>
          {doc.sharedSymbols.length > 0 && (
            <TierGroup
              title="Shared Across Groups"
              open={openTiers.shared}
              active={
                activeGroupItem?.kind === "shared" && !sharedHasSelectedSymbol
              }
              containsActive={
                activeGroupItem?.kind === "shared" && sharedHasSelectedSymbol
              }
              onToggle={() => toggleTier("shared")}
              onSelect={() => onSelect({ type: "section", section: "shared" })}
            >
              <ul className={styles.symbolList}>
                {doc.sharedSymbols.map((item) => (
                  <SymbolRow
                    key={item.symbol.id}
                    symbol={item.symbol}
                    depth={0}
                    relation="shared"
                    edgeChange={item.edgeChange}
                    showFile
                    active={
                      selection?.type === "symbol" &&
                      selection.id === item.symbol.id
                    }
                    onSelect={() =>
                      onSelect({ type: "symbol", id: item.symbol.id })
                    }
                  />
                ))}
              </ul>
            </TierGroup>
          )}

          {doc.groups.length > 0 && (
            <TierGroup
              title="Groups"
              open={openTiers.groups}
              onToggle={() => toggleTier("groups")}
            >
              {doc.groups.map((group) => {
                const isStageGroup =
                  activeGroupItem?.kind === "group" &&
                  activeGroupItem.group.group.id === group.group.id;
                const groupHasSelectedSymbol =
                  selectedSymbolId !== null &&
                  (group.sharedSymbols.some(
                    (s) => s.symbol.id === selectedSymbolId,
                  ) ||
                    group.symbols.some(
                      (s) => s.symbol.id === selectedSymbolId,
                    ));
                return (
                  <GroupOutlineItem
                    key={group.group.id}
                    group={group}
                    summaryState={groupSummaries?.[group.group.id]}
                    focused={isStageGroup && !groupHasSelectedSymbol}
                    containsActive={isStageGroup && groupHasSelectedSymbol}
                    selection={selection}
                    onSelectGroup={() =>
                      onSelect({ type: "group", id: group.group.id })
                    }
                    onSelectSymbol={(id) => onSelect({ type: "symbol", id })}
                  />
                );
              })}
            </TierGroup>
          )}

          {doc.ungroupedSymbols.length > 0 && (
            <TierGroup
              title="Ungrouped"
              open={openTiers.ungrouped}
              active={
                activeGroupItem?.kind === "ungrouped" &&
                !ungroupedHasSelectedSymbol
              }
              containsActive={
                activeGroupItem?.kind === "ungrouped" &&
                ungroupedHasSelectedSymbol
              }
              onToggle={() => toggleTier("ungrouped")}
              onSelect={() =>
                onSelect({ type: "section", section: "ungrouped" })
              }
            >
              <ul className={styles.symbolList}>
                {doc.ungroupedSymbols.map((item) => (
                  <SymbolRow
                    key={item.symbol.id}
                    symbol={item.symbol}
                    depth={0}
                    edgeChange={item.edgeChange}
                    showFile
                    active={
                      selection?.type === "symbol" &&
                      selection.id === item.symbol.id
                    }
                    onSelect={() =>
                      onSelect({ type: "symbol", id: item.symbol.id })
                    }
                  />
                ))}
              </ul>
            </TierGroup>
          )}

          {doc.cosmeticSymbols.length > 0 && (
            <TierGroup
              title="Cosmetic"
              open={openTiers.cosmetic}
              active={
                activeGroupItem?.kind === "cosmetic" &&
                !cosmeticHasSelectedSymbol
              }
              containsActive={
                activeGroupItem?.kind === "cosmetic" &&
                cosmeticHasSelectedSymbol
              }
              onToggle={() => toggleTier("cosmetic")}
              onSelect={() =>
                onSelect({ type: "section", section: "cosmetic" })
              }
            >
              <ul className={styles.symbolList}>
                {doc.cosmeticSymbols.map((symbol) => (
                  <SymbolRow
                    key={symbol.id}
                    symbol={symbol}
                    depth={0}
                    showFile
                    active={
                      selection?.type === "symbol" && selection.id === symbol.id
                    }
                    onSelect={() => onSelect({ type: "symbol", id: symbol.id })}
                  />
                ))}
              </ul>
            </TierGroup>
          )}

          {doc.files.length > 0 && (
            <TierGroup
              title="Files"
              open={openTiers.files}
              onToggle={() => toggleTier("files")}
            >
              <FileDiffList
                files={doc.files}
                activeFile={
                  activeGroupItem?.kind === "file"
                    ? activeGroupItem.file.file
                    : null
                }
                onSelect={onSelect}
              />
            </TierGroup>
          )}
        </div>
      ) : (
        <div className={styles.sidebarBody}>
          {fileTree.map((pkg) => (
            <PackageGroup
              key={pkg.name}
              pkg={pkg}
              activeFile={
                activeFileItem?.kind === "semantic_file"
                  ? activeFileItem.file
                  : null
              }
              selection={selection}
              onSelect={onSelect}
            />
          ))}

          {delta.files.length > 0 && (
            <TierGroup
              title="Files"
              open={openTiers.files}
              onToggle={() => toggleTier("files")}
            >
              <FileDiffList
                files={delta.files}
                activeFile={
                  activeFileItem?.kind === "raw_file"
                    ? activeFileItem.file
                    : null
                }
                onSelect={onSelect}
              />
            </TierGroup>
          )}
        </div>
      )}
    </aside>
  );
};

const TierGroup: React.FC<{
  title: string;
  open: boolean;
  active?: boolean;
  containsActive?: boolean;
  onToggle: () => void;
  onSelect?: () => void;
  children: React.ReactNode;
}> = ({
  title,
  open,
  active = false,
  containsActive = false,
  onToggle,
  onSelect,
  children,
}) => (
  <section
    className={`${styles.tierGroup} ${containsActive ? styles.tierGroupContainsActive : ""}`}
  >
    {onSelect ? (
      <div
        className={`${styles.tierHeaderRow} ${active ? styles.tierHeaderRowActive : ""}`}
      >
        <button
          type="button"
          className={styles.tierChevronBtn}
          onClick={onToggle}
          aria-label={open ? `Collapse ${title}` : `Expand ${title}`}
        >
          <Chevron open={open} />
        </button>
        <button
          type="button"
          className={styles.tierSelectBtn}
          onClick={onSelect}
          title={`Open ${title}`}
        >
          <span className={styles.tierTitle}>{title}</span>
        </button>
      </div>
    ) : (
      <button type="button" className={styles.tierHeader} onClick={onToggle}>
        <Chevron open={open} />
        <span className={styles.tierTitle}>{title}</span>
      </button>
    )}
    {open && <div className={styles.tierContent}>{children}</div>}
  </section>
);

const outlineArchetypeClass: Record<GroupArchetype, string> = {
  api_change: styles.archetypeApi,
  new_code: styles.archetypeNewCode,
  removal: styles.archetypeRemoval,
  restructure: styles.archetypeRestructure,
  wiring: styles.archetypeWiring,
  tests: styles.archetypeTests,
  logic_update: styles.archetypeLogic,
  cosmetic: styles.archetypeCosmetic,
};

const GroupOutlineItem: React.FC<{
  group: GroupSectionData;
  summaryState?: GroupSummaryState;
  focused: boolean;
  containsActive?: boolean;
  selection: Selection;
  onSelectGroup: () => void;
  onSelectSymbol: (id: string) => void;
}> = ({
  group,
  summaryState,
  focused,
  containsActive = false,
  selection,
  onSelectGroup,
  onSelectSymbol,
}) => {
  const [open, setOpen] = useState(true);

  const renderSymbolRow = (item: GroupSymbol) => (
    <SymbolRow
      key={item.symbol.id}
      symbol={item.symbol}
      depth={item.depth}
      relation={item.isSharedHub ? "shared" : item.relation}
      edgeChange={item.edgeChange}
      showFile
      active={selection?.type === "symbol" && selection.id === item.symbol.id}
      onSelect={() => onSelectSymbol(item.symbol.id)}
    />
  );

  const scopeText = group.group.scope || archetypeLabel(group.group.archetype);
  const archetypeText = archetypeLabel(group.group.archetype);
  const summaryText = summaryState?.text ?? group.group.summary;
  const archetypeClass =
    outlineArchetypeClass[group.group.archetype] ?? styles.archetypeLogic;
  const title = groupTitle(group.group);
  const tooltip = summaryText
    ? `${title}\n${summaryText} - click to open this group`
    : `${title} - click to open this group`;

  return (
    <div
      className={`${styles.groupItem} ${focused ? styles.groupFocused : ""} ${containsActive ? styles.groupContainsActive : ""}`}
    >
      <div className={styles.groupHeaderRow}>
        <button
          type="button"
          className={styles.groupChevronBtn}
          onClick={() => setOpen((v) => !v)}
          aria-label={open ? "Collapse group" : "Expand group"}
        >
          <Chevron open={open} />
        </button>
        <button
          type="button"
          className={styles.groupHeader}
          onClick={onSelectGroup}
          title={tooltip}
        >
          <span className={styles.groupTitleStack}>
            <span className={`${styles.groupArchetypeTag} ${archetypeClass}`}>
              {archetypeText}
            </span>
            <span className={styles.groupTitleText}>{scopeText}</span>
            {summaryText && (
              <span className={styles.groupTitleSub}>{summaryText}</span>
            )}
          </span>
        </button>
      </div>
      {open && (
        <ul className={`${styles.symbolList} ${styles.treeBranch}`}>
          {group.sharedSymbols.map(renderSymbolRow)}
          {group.symbols.map(renderSymbolRow)}
        </ul>
      )}
    </div>
  );
};

interface PkgGroupData {
  name: string;
  files: { file: string; shortFile: string; symbols: SymbolDelta[] }[];
}

const PackageGroup: React.FC<{
  pkg: PkgGroupData;
  activeFile: string | null;
  selection: Selection;
  onSelect: (sel: Selection) => void;
}> = ({ pkg, activeFile, selection, onSelect }) => {
  const [open, setOpen] = useState(true);

  return (
    <section className={styles.tierGroup}>
      <button
        type="button"
        className={styles.tierHeader}
        onClick={() => setOpen((v) => !v)}
      >
        <Chevron open={open} />
        <span className={styles.tierTitle}>{pkg.name}</span>
      </button>
      {open && (
        <div className={styles.tierContent}>
          {pkg.files.map((f) => {
            const isStageFile = activeFile === f.file;
            const fileHasSelectedSymbol =
              selection?.type === "symbol" &&
              f.symbols.some((s) => s.id === selection.id);
            return (
              <div
                key={f.file}
                className={`${styles.fileSectionGroup} ${
                  isStageFile && fileHasSelectedSymbol
                    ? styles.fileSectionContainsActive
                    : ""
                }`}
              >
                <button
                  type="button"
                  className={`${styles.fileSectionLabel} ${styles.fileSectionLabelBtn} ${
                    isStageFile && !fileHasSelectedSymbol
                      ? styles.fileSectionLabelBtnActive
                      : ""
                  }`}
                  title={f.file}
                  onClick={() =>
                    onSelect({ type: "file_section", file: f.file })
                  }
                >
                  {f.shortFile}
                </button>
                <ul className={`${styles.symbolList} ${styles.treeBranch}`}>
                  {f.symbols.map((symbol) => (
                    <SymbolRow
                      key={symbol.id}
                      symbol={symbol}
                      depth={0}
                      active={
                        selection?.type === "symbol" &&
                        selection.id === symbol.id
                      }
                      onSelect={() =>
                        onSelect({ type: "symbol", id: symbol.id })
                      }
                    />
                  ))}
                </ul>
              </div>
            );
          })}
        </div>
      )}
    </section>
  );
};

const SymbolRow: React.FC<{
  symbol: SymbolDelta;
  depth: number;
  relation?: string;
  edgeChange?: EdgeDelta["change"];
  showFile?: boolean;
  active: boolean;
  onSelect: () => void;
}> = ({ symbol, depth, relation, edgeChange, showFile, active, onSelect }) => {
  const file = symbolFile(symbol);
  const relChangeClass =
    edgeChange === "added"
      ? styles.relAdded
      : edgeChange === "removed"
        ? styles.relRemoved
        : "";
  return (
    <li
      className={styles.symbolItem}
      style={
        depth > 0
          ? ({ "--tree-depth": depth } as React.CSSProperties)
          : undefined
      }
    >
      <button
        type="button"
        className={`${styles.symbolBtn} ${active ? styles.symbolBtnActive : ""}`}
        onClick={onSelect}
        title={`${symbol.qualified_name} (${file})`}
      >
        <div className={styles.symbolRowContent}>
          <div className={styles.symbolRowMain}>
            {depth > 0 && (
              <span
                className={`${styles.treeConnector} ${relation ? relChangeClass : ""}`}
                title={
                  relation
                    ? treeRelationTooltip(relation, edgeChange)
                    : "Nested under the symbol above"
                }
              >
                <CornerDownRight size={ICON_SIZE.xs} aria-hidden="true" />
                {relation}
              </span>
            )}
            {relation && depth === 0 && (
              <span
                className={`${styles.symbolRelTag} ${relation === "shared" ? styles.relShared : ""}`}
                title={treeRelationTooltip(relation, edgeChange)}
              >
                {relation}
              </span>
            )}
            <span className={styles.symbolName}>{symbol.qualified_name}</span>
          </div>
          {showFile && file && (
            <div className={styles.symbolRowFile}>{compactFileLabel(file)}</div>
          )}
        </div>
      </button>
    </li>
  );
};

const FileDiffList: React.FC<{
  files: FileDiff[];
  activeFile: string | null;
  onSelect: (sel: Selection) => void;
}> = ({ files, activeFile, onSelect }) => (
  <ul className={styles.symbolList}>
    {files.map((raw) => {
      const active = activeFile === raw.file;
      return (
        <li key={`${raw.file}:${raw.reason}`}>
          <button
            type="button"
            className={`${styles.symbolBtn} ${active ? styles.symbolBtnActive : ""}`}
            onClick={() => onSelect({ type: "file", file: raw.file })}
          >
            <span className={styles.symbolName}>{raw.file}</span>
            <span className={styles.symbolOpTag}>
              +{raw.added_lines}/-{raw.removed_lines}
            </span>
          </button>
        </li>
      );
    })}
  </ul>
);

function buildFileTree(nodes: SymbolDelta[]): PkgGroupData[] {
  const pkgMap = new Map<string, Map<string, SymbolDelta[]>>();

  for (const n of nodes) {
    if (n.role !== "changed") continue;
    const file = symbolFile(n) || "(unknown)";
    const parts = file.split("/");
    const pkg =
      parts.length >= 2 &&
      (parts[0] === "crates" || parts[0] === "packages" || parts[0] === "apps")
        ? `${parts[0]}/${parts[1]}`
        : parts[0];

    let fileMap = pkgMap.get(pkg);
    if (!fileMap) {
      fileMap = new Map();
      pkgMap.set(pkg, fileMap);
    }
    let fileSymbols = fileMap.get(file);
    if (!fileSymbols) {
      fileSymbols = [];
      fileMap.set(file, fileSymbols);
    }
    fileSymbols.push(n);
  }

  return Array.from(pkgMap.entries())
    .sort(([a], [b]) => a.localeCompare(b))
    .map(([name, fileMap]) => ({
      name,
      files: Array.from(fileMap.entries())
        .sort(([a], [b]) => a.localeCompare(b))
        .map(([file, fileSymbols]) => ({
          file,
          shortFile: file.startsWith(`${name}/`)
            ? file.slice(name.length + 1)
            : file,
          symbols: fileSymbols,
        })),
    }));
}
