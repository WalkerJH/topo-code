import { FitAddon } from "@xterm/addon-fit";
import { WebglAddon } from "@xterm/addon-webgl";
import { type ITheme, Terminal } from "@xterm/xterm";
import "@xterm/xterm/css/xterm.css";
import { Plus, X } from "lucide-react";
import type React from "react";
import { useCallback, useEffect, useRef, useState } from "react";
import {
  consoleSessionWsUrl,
  createConsoleSession,
  deleteConsoleSession,
} from "../../client";
import { Button } from "../../primitives/Button";
import { EmptyState } from "../../primitives/EmptyState";
import { ErrorBanner } from "../../primitives/ErrorBanner";
import { ICON_SIZE } from "../../tokens";
import {
  moveItem,
  type TabDropPosition,
  useTabDragReorder,
} from "../tabReorder";
import styles from "./ConsolePane.module.css";

interface ConsoleTab {
  id: string;
  token: string;
  title: string;
  shell: string;
  exited: boolean;
  exitCode: number | null;
}

export interface ConsolePaneProps {
  repo: string;
  active: boolean;
}

export function readTerminalTheme(): ITheme {
  const cs = getComputedStyle(document.documentElement);
  const v = (name: string, fallback: string) =>
    cs.getPropertyValue(name).trim() || fallback;
  const isLight = document.documentElement.dataset.theme === "light";
  const bg = v("--bg-code", isLight ? "#f4f5f7" : "#0a0b0d");
  const fg = v("--text", isLight ? "#262b32" : "#e6e8ec");
  const selection = v(
    "--selection-bg",
    isLight ? "rgba(23, 100, 179, 0.22)" : "rgba(244, 245, 247, 0.16)",
  );
  const cursor = v("--text", fg);
  if (isLight) {
    return {
      background: bg,
      foreground: fg,
      cursor,
      cursorAccent: bg,
      selectionBackground: selection,
      black: "#262b32",
      red: "#c42b32",
      green: "#11725c",
      yellow: "#855b10",
      blue: "#1764b3",
      magenta: "#6d3fa0",
      cyan: "#0e6b73",
      white: "#d5d9e0",
      brightBlack: "#5c6470",
      brightRed: "#d93d44",
      brightGreen: "#168f73",
      brightYellow: "#9c6d16",
      brightBlue: "#2071c0",
      brightMagenta: "#8250b8",
      brightCyan: "#14828c",
      brightWhite: "#f4f5f7",
    };
  }
  return {
    background: bg,
    foreground: fg,
    cursor,
    cursorAccent: bg,
    selectionBackground: selection,
    black: "#1c1f24",
    red: "#f0686c",
    green: "#34b393",
    yellow: "#d9a441",
    blue: "#45a2f8",
    magenta: "#c4b6e3",
    cyan: "#6fd1d1",
    white: "#cfd4dc",
    brightBlack: "#636a76",
    brightRed: "#ff8e92",
    brightGreen: "#5ccab0",
    brightYellow: "#eac06c",
    brightBlue: "#7bbcf9",
    brightMagenta: "#d8cef0",
    brightCyan: "#8ad4d4",
    brightWhite: "#f4f5f7",
  };
}

export function readTerminalFont(): string {
  const cs = getComputedStyle(document.documentElement);
  return (
    cs.getPropertyValue("--font-mono").trim() ||
    "ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace"
  );
}

interface ConsoleTerminalViewProps {
  tab: ConsoleTab;
  active: boolean;
  paneActive: boolean;
  onExit: (id: string, exitCode: number | null) => void;
}

const ConsoleTerminalView: React.FC<ConsoleTerminalViewProps> = ({
  tab,
  active,
  paneActive,
  onExit,
}) => {
  const hostRef = useRef<HTMLDivElement | null>(null);
  const terminalRef = useRef<Terminal | null>(null);
  const fitAddonRef = useRef<FitAddon | null>(null);
  const wsRef = useRef<WebSocket | null>(null);
  const onExitRef = useRef(onExit);
  onExitRef.current = onExit;

  const sendResize = useCallback(() => {
    const term = terminalRef.current;
    const ws = wsRef.current;
    if (!term || !ws || ws.readyState !== WebSocket.OPEN) return;
    ws.send(
      JSON.stringify({
        type: "resize",
        cols: term.cols,
        rows: term.rows,
      }),
    );
  }, []);

  const fitAndSync = useCallback(() => {
    const fitAddon = fitAddonRef.current;
    const host = hostRef.current;
    if (!fitAddon || !host) return;
    if (host.clientWidth < 16 || host.clientHeight < 16) return;
    try {
      fitAddon.fit();
      sendResize();
    } catch {
      // Ignore transient fit errors while container is hidden or unmounted.
    }
  }, [sendResize]);

  useEffect(() => {
    const host = hostRef.current;
    if (!host) return;

    const term = new Terminal({
      cursorBlink: true,
      fontSize: 14,
      lineHeight: 1,
      letterSpacing: 0,
      customGlyphs: true,
      rescaleOverlappingGlyphs: true,
      fontFamily: readTerminalFont(),
      theme: readTerminalTheme(),
      scrollback: 5000,
    });
    const fitAddon = new FitAddon();
    term.loadAddon(fitAddon);
    term.open(host);

    try {
      const webglAddon = new WebglAddon();
      webglAddon.onContextLoss(() => {
        webglAddon.dispose();
      });
      term.loadAddon(webglAddon);
    } catch {
      // Keep xterm's DOM renderer when WebGL2 is unavailable.
    }

    terminalRef.current = term;
    fitAddonRef.current = fitAddon;

    let cancelled = false;
    let rafId: number | null = null;
    const encoder = new TextEncoder();

    const dataDisposable = term.onData((data) => {
      const ws = wsRef.current;
      if (ws && ws.readyState === WebSocket.OPEN) {
        ws.send(encoder.encode(data));
      }
    });

    const themeObserver = new MutationObserver(() => {
      term.options.theme = readTerminalTheme();
    });
    themeObserver.observe(document.documentElement, {
      attributes: true,
      attributeFilter: ["data-theme"],
    });

    const resizeObserver = new ResizeObserver(() => {
      if (rafId !== null) window.cancelAnimationFrame(rafId);
      rafId = window.requestAnimationFrame(() => {
        rafId = null;
        fitAndSync();
      });
    });
    resizeObserver.observe(host);

    void (async () => {
      try {
        const wsUrl = await consoleSessionWsUrl(tab.id, tab.token);
        if (cancelled) return;
        const ws = new WebSocket(wsUrl);
        ws.binaryType = "arraybuffer";
        wsRef.current = ws;

        ws.addEventListener("open", () => {
          if (cancelled) {
            ws.close();
            return;
          }
          fitAndSync();
        });

        ws.addEventListener("message", (event) => {
          if (cancelled) return;
          if (event.data instanceof ArrayBuffer) {
            term.write(new Uint8Array(event.data));
            return;
          }
          if (typeof event.data === "string") {
            try {
              const msg = JSON.parse(event.data) as {
                type?: string;
                exit_code?: number | null;
              };
              if (msg.type === "exit") {
                const code = msg.exit_code ?? null;
                term.write(
                  code === null
                    ? "\r\n\x1b[2m[Process exited]\x1b[0m\r\n"
                    : `\r\n\x1b[2m[Process exited with code ${code}]\x1b[0m\r\n`,
                );
                onExitRef.current(tab.id, code);
              }
            } catch {
              term.write(event.data);
            }
          }
        });
      } catch (err) {
        if (!cancelled) {
          const message =
            err instanceof Error ? err.message : "Failed to connect console";
          term.write(`\r\n\x1b[31m[${message}]\x1b[0m\r\n`);
        }
      }
    })();

    return () => {
      cancelled = true;
      if (rafId !== null) window.cancelAnimationFrame(rafId);
      resizeObserver.disconnect();
      themeObserver.disconnect();
      dataDisposable.dispose();
      const ws = wsRef.current;
      wsRef.current = null;
      if (
        ws &&
        (ws.readyState === WebSocket.OPEN ||
          ws.readyState === WebSocket.CONNECTING)
      ) {
        ws.close();
      }
      term.dispose();
      terminalRef.current = null;
      fitAddonRef.current = null;
    };
  }, [tab.id, tab.token, fitAndSync]);

  useEffect(() => {
    if (!active || !paneActive) return;
    const raf = window.requestAnimationFrame(() => {
      fitAndSync();
      terminalRef.current?.focus();
    });
    return () => window.cancelAnimationFrame(raf);
  }, [active, paneActive, fitAndSync]);

  return (
    <div
      className={`${styles.terminalPane} ${
        !active ? styles.terminalPaneHidden : ""
      }`}
      aria-hidden={!active}
      inert={!active}
    >
      <div ref={hostRef} className={styles.terminalHost} />
    </div>
  );
};

export const ConsolePane: React.FC<ConsolePaneProps> = ({ repo, active }) => {
  const [tabs, setTabs] = useState<ConsoleTab[]>([]);
  const [activeTabId, setActiveTabId] = useState<string | null>(null);
  const [creating, setCreating] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const tabsRef = useRef<ConsoleTab[]>([]);
  tabsRef.current = tabs;
  const initializedRef = useRef(false);
  const nextNumberRef = useRef(1);
  const unmountedRef = useRef(false);

  const openNewTab = useCallback(async () => {
    setError(null);
    setCreating(true);
    try {
      const created = await createConsoleSession({ repo });
      if (unmountedRef.current) {
        void deleteConsoleSession(created.id);
        return;
      }
      const num = nextNumberRef.current++;
      const label = num === 1 ? created.title : `${created.title} ${num}`;
      const tab: ConsoleTab = {
        id: created.id,
        token: created.token,
        title: label,
        shell: created.shell,
        exited: created.exited,
        exitCode: created.exit_code,
      };
      setTabs((prev) => [...prev, tab]);
      setActiveTabId(tab.id);
    } catch (err) {
      if (!unmountedRef.current) {
        setError(
          err instanceof Error ? err.message : "Failed to open console tab",
        );
      }
    } finally {
      if (!unmountedRef.current) {
        setCreating(false);
      }
    }
  }, [repo]);

  const closeTab = useCallback((id: string) => {
    setTabs((prev) => {
      const idx = prev.findIndex((t) => t.id === id);
      if (idx === -1) return prev;
      const next = prev.filter((t) => t.id !== id);
      setActiveTabId((current) => {
        if (current !== id) return current;
        if (next.length === 0) return null;
        return next[Math.min(idx, next.length - 1)]?.id ?? null;
      });
      return next;
    });
    void deleteConsoleSession(id).catch(() => {
      // Best-effort cleanup; server also reaps on repo switch / shutdown.
    });
  }, []);

  const handleExit = useCallback((id: string, exitCode: number | null) => {
    setTabs((prev) =>
      prev.map((tab) =>
        tab.id === id ? { ...tab, exited: true, exitCode } : tab,
      ),
    );
  }, []);

  const reorderTabs = useCallback(
    (draggedId: string, targetId: string, position: TabDropPosition) => {
      setTabs((prev) => {
        const next = moveItem(
          prev,
          prev.findIndex((tab) => tab.id === draggedId),
          prev.findIndex((tab) => tab.id === targetId),
          position,
        );
        return next.every((tab, index) => tab === prev[index]) ? prev : next;
      });
    },
    [],
  );

  const { draggingId, dropTarget, getTabDragProps, getContainerDragProps } =
    useTabDragReorder(reorderTabs);
  const lastTabId = tabs.length > 0 ? tabs[tabs.length - 1].id : null;

  useEffect(() => {
    if (!active || initializedRef.current) return;
    initializedRef.current = true;
    void openNewTab();
  }, [active, openNewTab]);

  useEffect(() => {
    unmountedRef.current = false;
    return () => {
      unmountedRef.current = true;
      for (const tab of tabsRef.current) {
        void deleteConsoleSession(tab.id).catch(() => {});
      }
    };
  }, []);

  return (
    <div className={styles.pane} data-console-pane="true">
      <div className={styles.tabsBar}>
        <div
          className={styles.tabsScroll}
          role="tablist"
          aria-label="Open consoles"
          {...getContainerDragProps(lastTabId)}
        >
          {tabs.map((tab) => {
            const isActive = tab.id === activeTabId;
            const isDragging = tab.id === draggingId;
            const dropPosition =
              dropTarget?.id === tab.id ? dropTarget.position : null;
            return (
              <div
                key={tab.id}
                className={`${styles.tab} ${isActive ? styles.tabActive : ""} ${
                  isDragging ? styles.tabDragging : ""
                } ${
                  dropPosition === "before"
                    ? styles.tabDropBefore
                    : dropPosition === "after"
                      ? styles.tabDropAfter
                      : ""
                }`}
                {...getTabDragProps(tab.id)}
              >
                <button
                  type="button"
                  role="tab"
                  aria-selected={isActive}
                  className={styles.tabLabel}
                  onClick={() => setActiveTabId(tab.id)}
                  title={tab.exited ? `${tab.shell} (exited)` : `${tab.shell}`}
                >
                  {tab.exited && (
                    <span
                      className={styles.tabStatusDot}
                      title="Process exited"
                    >
                      ○
                    </span>
                  )}
                  <span className={styles.tabName}>{tab.title}</span>
                </button>
                <button
                  type="button"
                  className={styles.tabClose}
                  onClick={(event) => {
                    event.stopPropagation();
                    closeTab(tab.id);
                  }}
                  title={`Close ${tab.title}`}
                  aria-label={`Close ${tab.title}`}
                >
                  <X size={ICON_SIZE.xs} aria-hidden="true" />
                </button>
              </div>
            );
          })}
          <div className={styles.toolbarActions}>
            <Button
              size="xs"
              variant="ghost"
              onClick={() => void openNewTab()}
              disabled={creating}
              aria-label="New console tab"
              title="New console tab"
            >
              <Plus size={ICON_SIZE.xs} aria-hidden="true" />
            </Button>
          </div>
        </div>
      </div>

      {error && <ErrorBanner variant="strip">{error}</ErrorBanner>}

      <div className={styles.terminalStage}>
        {tabs.length === 0 ? (
          <div className={styles.emptyWrap}>
            <EmptyState fill={false}>
              {creating ? "Starting console…" : "No open console tabs."}
            </EmptyState>
            {!creating && (
              <Button onClick={() => void openNewTab()}>
                <Plus size={ICON_SIZE.xs} aria-hidden="true" />
                New Console
              </Button>
            )}
          </div>
        ) : (
          tabs.map((tab) => (
            <ConsoleTerminalView
              key={tab.id}
              tab={tab}
              active={tab.id === activeTabId}
              paneActive={active}
              onExit={handleExit}
            />
          ))
        )}
      </div>
    </div>
  );
};
