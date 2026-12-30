import { FitAddon } from "@xterm/addon-fit";
import { WebglAddon } from "@xterm/addon-webgl";
import { Terminal } from "@xterm/xterm";
import "@xterm/xterm/css/xterm.css";
import type React from "react";
import { useCallback, useEffect, useRef } from "react";
import { type CreatedConsoleSession, consoleSessionWsUrl } from "../../client";
import { readTerminalFont, readTerminalTheme } from "../console/ConsolePane";
import styles from "./GitActions.module.css";

export interface GitCommandTerminalProps {
  session: CreatedConsoleSession;
  onExit?: () => void;
}

export const GitCommandTerminal: React.FC<GitCommandTerminalProps> = ({
  session,
  onExit,
}) => {
  const hostRef = useRef<HTMLDivElement | null>(null);
  const terminalRef = useRef<Terminal | null>(null);
  const fitAddonRef = useRef<FitAddon | null>(null);
  const wsRef = useRef<WebSocket | null>(null);
  const onExitRef = useRef(onExit);

  useEffect(() => {
    onExitRef.current = onExit;
  }, [onExit]);

  const sendResize = useCallback(() => {
    const term = terminalRef.current;
    const ws = wsRef.current;
    if (!term || !ws || ws.readyState !== WebSocket.OPEN) return;
    ws.send(
      JSON.stringify({ type: "resize", cols: term.cols, rows: term.rows }),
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
      // Ignore transient fit errors while the popover is laying out.
    }
  }, [sendResize]);

  useEffect(() => {
    const host = hostRef.current;
    if (!host) return;

    const term = new Terminal({
      cursorBlink: true,
      fontSize: 12,
      lineHeight: 1,
      letterSpacing: 0,
      customGlyphs: true,
      rescaleOverlappingGlyphs: true,
      fontFamily: readTerminalFont(),
      theme: readTerminalTheme(),
      scrollback: 1000,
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
    let exitHandled = false;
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
        const wsUrl = await consoleSessionWsUrl(session.id, session.token);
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
          term.focus();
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
                if (exitHandled) return;
                exitHandled = true;
                // The parent owns the session lifecycle; leave it in place until
                // the popover closes so its output remains readable.
                const code = msg.exit_code ?? null;
                term.write(
                  code === null
                    ? "\r\n\x1b[2m[Process exited]\x1b[0m\r\n"
                    : `\r\n\x1b[2m[Process exited with code ${code}]\x1b[0m\r\n`,
                );
                onExitRef.current?.();
              }
            } catch {
              term.write(event.data);
            }
          }
        });

        ws.addEventListener("close", () => {
          if (cancelled || exitHandled) return;
          term.write("\r\n\x1b[2m[Connection closed]\x1b[0m\r\n");
        });
      } catch (err) {
        if (!cancelled) {
          const message =
            err instanceof Error ? err.message : "Failed to start git command";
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
  }, [session.id, session.token, fitAndSync]);

  return <div ref={hostRef} className={styles.pushTerminal} />;
};
