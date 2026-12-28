import { useEffect, useRef, useState } from "react";
import { FitAddon } from "@xterm/addon-fit";
import { Unicode11Addon } from "@xterm/addon-unicode11";
import { WebLinksAddon } from "@xterm/addon-web-links";
import { Terminal as XTerm } from "@xterm/xterm";
import "@xterm/xterm/css/xterm.css";
import useConnectionState from "../hooks/useConnectionState";
import { connectTerminal } from "../realtime";

const FONT_SIZE_PX = 13;
const FALLBACK_FONT = "monospace";
const TERMINAL_FONT = '"JetBrainsMono Nerd Font Mono"';

const THEME = {
  foreground: "#d2d2d2",
  background: "#2b2b2b",
  cursor: "#adadad",
  black: "#000000",
  red: "#d81e00",
  green: "#5ea702",
  yellow: "#cfae00",
  blue: "#427ab3",
  magenta: "#89658e",
  cyan: "#00a7aa",
  white: "#dbded8",
  brightBlack: "#686a66",
  brightRed: "#f54235",
  brightGreen: "#99e343",
  brightYellow: "#fdeb61",
  brightBlue: "#84b0d8",
  brightMagenta: "#bc94b7",
  brightCyan: "#37e6e8",
  brightWhite: "#f1f1f0",
};

interface TerminalProps {
  containerId: string;
}

export default function Terminal({ containerId }: TerminalProps) {
  const hostRef = useRef<HTMLDivElement>(null);
  const [unavailable, setUnavailable] = useState<string | null>(null);
  const connection = useConnectionState();

  useEffect(() => {
    const host = hostRef.current!;
    const xterm = new XTerm({
      allowProposedApi: true,
      fontFamily: FALLBACK_FONT,
      fontSize: FONT_SIZE_PX,
      scrollback: 0,
      theme: THEME,
    });
    const fit = new FitAddon();
    xterm.loadAddon(fit);
    xterm.loadAddon(new WebLinksAddon());
    xterm.loadAddon(new Unicode11Addon());
    xterm.unicode.activeVersion = "11";
    xterm.open(host);
    fit.fit();
    xterm.focus();

    const terminal = connectTerminal(containerId, {
      size: () => ({ cols: xterm.cols, rows: xterm.rows }),
      onOpen: () => {
        xterm.reset();
        setUnavailable(null);
      },
      onOutput: (data, processed) => xterm.write(data, processed),
      onUnavailable: setUnavailable,
    });

    xterm.onData(terminal.input);
    xterm.onResize(({ cols, rows }) => terminal.resize({ cols, rows }));
    xterm.onSelectionChange(() => {
      if (xterm.hasSelection()) document.execCommand("copy");
    });
    const resizeObserver = new ResizeObserver(() => fit.fit());
    resizeObserver.observe(host);

    let disposed = false;
    document.fonts.load(`${FONT_SIZE_PX}px ${TERMINAL_FONT}`).then(
      () => {
        if (disposed) return;
        xterm.options.fontFamily = `${TERMINAL_FONT}, ${FALLBACK_FONT}`;
        fit.fit();
      },
      (err) => console.error("Failed to load the terminal font:", err),
    );

    return () => {
      disposed = true;
      resizeObserver.disconnect();
      terminal.close();
      xterm.dispose();
    };
  }, [containerId]);

  const notice =
    connection === "refused"
      ? "The server refused the connection — sign in again, then reload"
      : connection === "disconnected"
        ? "Reconnecting…"
        : unavailable && `${unavailable} — retrying…`;

  return (
    <div className="relative flex-1 min-h-0 w-full" style={{ backgroundColor: THEME.background }}>
      <div ref={hostRef} role="application" aria-label="Agent terminal" className="absolute inset-0 overflow-hidden" />
      {notice && (
        <div role="status" className="absolute inset-x-0 top-0 z-10 bg-amber-900/90 px-4 py-2 text-center text-sm text-amber-200">
          {notice}
        </div>
      )}
    </div>
  );
}
