import { FileCode2, FileText, Folder, FolderOpen, Loader2 } from "lucide-react";
import type React from "react";
import { useCallback, useEffect, useRef, useState } from "react";
import { type FileTreeEntry, fetchFileTree } from "../../client";
import { Chevron } from "../../primitives/Chevron";
import { ICON_SIZE } from "../../tokens";
import styles from "./CodeWorkspace.module.css";

interface DirState {
  entries: FileTreeEntry[];
  loading: boolean;
  error: string | null;
  truncated: boolean;
}

interface FileTreeProps {
  repo: string;
  activePath: string | null;
  onOpenFile: (path: string) => void;
}

export const FileTree: React.FC<FileTreeProps> = ({
  repo,
  activePath,
  onOpenFile,
}) => {
  const [dirs, setDirs] = useState<Record<string, DirState>>({});
  const [expanded, setExpanded] = useState<Record<string, boolean>>({
    "": true,
  });
  const dirsRef = useRef(dirs);
  dirsRef.current = dirs;
  const requestSeqRef = useRef<Record<string, number>>({});
  const mountedRef = useRef(true);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const loadDir = useCallback(
    async (path: string) => {
      const seq = (requestSeqRef.current[path] ?? 0) + 1;
      requestSeqRef.current[path] = seq;
      setDirs((prev) => ({
        ...prev,
        [path]: {
          entries: prev[path]?.entries ?? [],
          truncated: prev[path]?.truncated ?? false,
          loading: true,
          error: null,
        },
      }));
      try {
        const res = await fetchFileTree(repo, path);
        if (!mountedRef.current || requestSeqRef.current[path] !== seq) {
          return;
        }
        setDirs((prev) => ({
          ...prev,
          [path]: {
            entries: res.entries,
            truncated: res.truncated,
            loading: false,
            error: null,
          },
        }));
      } catch (err) {
        if (!mountedRef.current || requestSeqRef.current[path] !== seq) {
          return;
        }
        setDirs((prev) => ({
          ...prev,
          [path]: {
            entries: prev[path]?.entries ?? [],
            truncated: prev[path]?.truncated ?? false,
            loading: false,
            error: err instanceof Error ? err.message : String(err),
          },
        }));
      }
    },
    [repo],
  );

  useEffect(() => {
    setDirs({});
    setExpanded({ "": true });
    requestSeqRef.current = {};
    void loadDir("");
  }, [loadDir]);

  const toggleDir = (path: string) => {
    const next = !expanded[path];
    setExpanded((prev) => ({ ...prev, [path]: next }));
    if (next && !dirsRef.current[path]) {
      void loadDir(path);
    }
  };

  const renderEntries = (path: string, depth: number): React.ReactNode => {
    const state = dirs[path];
    if (!state) {
      return <div className={styles.treeMuted}>Loading…</div>;
    }
    if (state.loading && state.entries.length === 0) {
      return (
        <div className={styles.treeMuted}>
          <Loader2
            size={ICON_SIZE.xs}
            className={styles.spinner}
            aria-hidden="true"
          />
          Loading…
        </div>
      );
    }
    if (state.error) {
      return (
        <div className={styles.treeError}>
          <span>{state.error}</span>
          <button
            type="button"
            className={styles.treeRetry}
            onClick={() => void loadDir(path)}
          >
            Retry
          </button>
        </div>
      );
    }
    if (state.entries.length === 0) {
      return <div className={styles.treeMuted}>Empty</div>;
    }
    return (
      <>
        {state.entries.map((entry) => {
          const isDir = entry.kind === "dir";
          const isOpen = isDir && Boolean(expanded[entry.path]);
          const isActive = !isDir && entry.path === activePath;
          return (
            <div key={entry.path}>
              <button
                type="button"
                className={`${styles.treeRow} ${isActive ? styles.treeRowActive : ""}`}
                style={{ paddingLeft: `${6 + depth * 12}px` }}
                onClick={() =>
                  isDir ? toggleDir(entry.path) : onOpenFile(entry.path)
                }
                title={entry.path}
              >
                {isDir ? (
                  <Chevron open={isOpen} />
                ) : (
                  <span className={styles.treeFileSpacer} />
                )}
                {isDir ? (
                  isOpen ? (
                    <FolderOpen size={ICON_SIZE.xs} aria-hidden="true" />
                  ) : (
                    <Folder size={ICON_SIZE.xs} aria-hidden="true" />
                  )
                ) : entry.language ? (
                  <FileCode2 size={ICON_SIZE.xs} aria-hidden="true" />
                ) : (
                  <FileText size={ICON_SIZE.xs} aria-hidden="true" />
                )}
                <span className={styles.treeName}>{entry.name}</span>
              </button>
              {isDir && isOpen && (
                <div>{renderEntries(entry.path, depth + 1)}</div>
              )}
            </div>
          );
        })}
        {state.truncated && (
          <div className={styles.treeMuted}>
            Showing first {state.entries.length} entries
          </div>
        )}
      </>
    );
  };

  return (
    <nav className={styles.fileTree} aria-label="Repository files">
      {renderEntries("", 0)}
    </nav>
  );
};
