// One shell of the service, on the page: xterm attached over the WebSocket. The shell
// outlives this view — what it said before is replayed on attach — and it goes on after
// the page stops looking. Any container with a `sh` will do.

import { FitAddon } from '@xterm/addon-fit';
import { SearchAddon } from '@xterm/addon-search';
import { WebLinksAddon } from '@xterm/addon-web-links';
import { Terminal as XTerm, type ITheme } from '@xterm/xterm';
import '@xterm/xterm/css/xterm.css';
import { useEffect, useRef } from 'react';
import { key } from '../../lib/api';
import { onSchemeChange } from '../../lib/theme';
import { shellExited, takeWaiting, terminalEvents } from '../../lib/terminals';
import type { ShellInfo } from '../../lib/types';

/** What the dock's toolbar acts on. */
export interface TerminalHandle {
  focus(): void;
  fit(): void;
  /** Into the shell as a paste: lines are not run until the user says so. */
  paste(text: string): void;
  term: XTerm;
  search: SearchAddon;
}

const FONT = 'chat.termFontSize';

export function fontSize(): number {
  return Number(localStorage.getItem(FONT)) || 13;
}

export function setFontSize(px: number) {
  localStorage.setItem(FONT, String(Math.min(Math.max(px, 9), 24)));
}

/**
 * The page's mono stack, as a font name rather than as a variable.
 *
 * xterm builds `ctx.font` from this string — `${size}px ${fontFamily}` — and `var(--mono)` is not
 * a font shorthand. CSSOM ignores an invalid `font` in silence, so the context went on measuring
 * in `10px sans-serif`, which is proportional, while the glyphs were drawn in mono: cells measured
 * at the wrong width, the cursor landed mid-character, and `fit()` counted columns wrong. The
 * token is resolved here for the same reason `XTerminalTheme` resolves the colors.
 */
function monoStack(): string {
  const stack = getComputedStyle(document.documentElement).getPropertyValue('--mono').trim();
  return stack || 'monospace';
}

export function ShellTerminal({
  chat,
  shell,
  active,
  size,
  onHandle,
  onCwd,
}: {
  chat: string;
  shell: ShellInfo;
  active: boolean;
  size: number;
  onHandle: (id: string, handle: TerminalHandle | null) => void;
  /** The folder the shell is in, as it says before every prompt. */
  onCwd: (id: string, cwd: string) => void;
}) {
  const host = useRef<HTMLDivElement>(null);
  const self = useRef<TerminalHandle | null>(null);

  // The terminal and its attachment: one per shell, for as long as the dock shows it.
  useEffect(() => {
    const el = host.current;
    if (!el) return;
    const term = XTerminal();
    const fit = new FitAddon();
    const search = new SearchAddon();
    const links = new WebLinksAddon();
    term.loadAddon(fit);
    term.loadAddon(search);
    term.loadAddon(links);
    term.open(el);
    fit.fit();
    term.parser.registerOscHandler(7, (data) => {
      try {
        onCwd(shell.id, decodeURIComponent(new URL(data).pathname));
      } catch {
        // Not a URL: some other program's idea of OSC 7.
      }
      return true;
    });

    let ws: WebSocket | null = null;
    let retry: number | undefined;
    let stopped = false;
    const send = (data: Uint8Array<ArrayBuffer> | string) => {
      if (ws?.readyState === WebSocket.OPEN) ws.send(data);
    };
    const resize = () => {
      if (!el.isConnected || el.clientWidth === 0) return;
      fit.fit();
      send(JSON.stringify({ type: 'resize', cols: term.cols, rows: term.rows }));
    };
    function connect() {
      if (stopped) return;
      const scheme = location.protocol === 'https:' ? 'wss' : 'ws';
      ws = new WebSocket(`${scheme}://${location.host}/api/chats/${chat}/shells/${shell.id}/ws?key=${encodeURIComponent(key.get() ?? '')}`);
      ws.binaryType = 'arraybuffer';
      ws.onopen = () => {
        resize();
        // Whatever was waiting for this shell goes in as a paste.
        const waiting = takeWaiting(shell.id);
        if (waiting) {
          setTimeout(() => {
            if (!stopped) {
              term.focus();
              term.paste(waiting);
            }
          }, 250);
        }
      };
      ws.onmessage = (e) => {
        if (typeof e.data === 'string') {
          // Only the service's own notices come as text, already written for a terminal.
          if (e.data.includes('has exited')) {
            stopped = true;
            shellExited(shell.id);
          }
          term.writeln(e.data);
          return;
        }
        term.write(new Uint8Array(e.data));
      };
      ws.onerror = () => {};
      ws.onclose = () => {
        // A page that lost the service tries again; a shell that exited does not.
        if (stopped) return;
        term.writeln('\r\n\x1b[90m— lost the service; trying again…\x1b[0m');
        retry = window.setTimeout(connect, 1000);
      };
    }
    connect();
    // Text taken to this shell while it is attached goes in at once.
    const onType = (e: Event) => {
      const text = (e as CustomEvent<string>).detail === shell.id ? takeWaiting(shell.id) : undefined;
      if (text) {
        term.focus();
        term.paste(text);
      }
    };
    terminalEvents.addEventListener('type', onType);
    const typed = term.onData((data) => send(new TextEncoder().encode(data)));
    const observer = new ResizeObserver(resize);
    observer.observe(el);
    self.current = { focus: () => term.focus(), fit: resize, paste: (text) => term.paste(text), term, search };
    onHandle(shell.id, self.current);
    if (active) term.focus();
    // The palette is the page's: when the scheme in force changes, so does the terminal.
    const offScheme = onSchemeChange(() => {
      term.options.theme = XTerminalTheme();
    });

    return () => {
      stopped = true;
      clearTimeout(retry);
      observer.disconnect();
      typed.dispose();
      offScheme();
      terminalEvents.removeEventListener('type', onType);
      ws?.close();
      self.current = null;
      onHandle(shell.id, null);
      term.dispose();
    };
    // One attachment per shell; the handle reports up through refs it does not close over.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [chat, shell.id]);

  // In front: measured again and focused — a hidden terminal had no size to fit to.
  useEffect(() => {
    if (active) self.current?.fit();
    if (active) self.current?.focus();
  }, [active]);

  useEffect(() => {
    if (self.current && self.current.term.options.fontSize !== size) {
      self.current.term.options.fontSize = size;
      self.current.fit();
    }
  }, [size]);

  return <div ref={host} className={active ? 'tdock-term' : 'tdock-term off'} />;
}

/** The terminal, dressed in the page's own colors. */
function XTerminal() {
  return new XTerm({
    cursorBlink: true,
    fontSize: fontSize(),
    fontFamily: monoStack(),
    lineHeight: 1.35,
    scrollback: 10_000,
    allowProposedApi: true,
    theme: XTerminalTheme(),
  });
}

/** The page's tokens as xterm wants them; read again whenever the scheme changes. */
function XTerminalTheme(): ITheme {
  const css = (name: string) => getComputedStyle(document.documentElement).getPropertyValue(name).trim();
  const mint = css('--mint');
  const acc = css('--acc');
  const rgb = /^#([0-9a-f]{2})([0-9a-f]{2})([0-9a-f]{2})$/i.exec(acc);
  const selection = rgb
    ? `rgb(${rgb
        .slice(1)
        .map((h) => parseInt(h, 16))
        .join(' ')} / 0.28)`
    : 'rgb(79 195 255 / 0.28)';
  return {
    background: css('--bg-0'),
    foreground: css('--fg-0'),
    cursor: acc,
    cursorAccent: css('--bg-0'),
    selectionBackground: selection,
    black: css('--t-black'),
    brightBlack: css('--t-bright-black'),
    green: mint,
    brightGreen: mint,
    cyan: acc,
    brightCyan: css('--acc-strong'),
    yellow: css('--amber'),
    brightYellow: css('--amber'),
    red: css('--red'),
    brightRed: css('--red'),
    blue: css('--t-blue'),
    magenta: css('--t-magenta'),
    white: css('--t-white'),
    brightWhite: css('--t-bright-white'),
  };
}
