// The terminal dock of a thread: the chat's shells as tabs under the timeline, with the
// tools a terminal wants, docked and resizable or over the whole page.

import {
  Check,
  ChevronDown,
  ChevronUp,
  Copy,
  Download,
  Eraser,
  Maximize2,
  MessageSquarePlus,
  Minimize2,
  Plus,
  RotateCcw,
  ScrollText,
  Search,
  Terminal as TerminalIcon,
  X,
} from 'lucide-react';
import { copyText } from '../../lib/clipboard';
import { useEffect, useRef, useState, type PointerEvent as ReactPointerEvent } from 'react';
import { api, messageOf } from '../../lib/api';
import { confirm } from '../../lib/confirm';
import { cx } from '../../lib/cx';
import { putInComposer } from '../thread/Composer';
import {
  activate,
  closeShell,
  collapseDock,
  dockHeight,
  hideLogs,
  expandDock,
  newShell,
  refreshShells,
  terminalTitle,
  toggleFull,
  useDock,
} from '../../lib/terminals';
import { toast } from '../../lib/toasts';
import { useStoreState } from '../../lib/store';
import type { Container } from '../../lib/types';
import { IconButton, Menu } from '../ui';
import { ContainerLogs } from './ContainerLogs';
import { fontSize, setFontSize, ShellTerminal, type TerminalHandle } from './ShellTerminal';
import { KeyRow } from './KeyRow';
import { useAxis } from '../../lib/axes';

export function TerminalDock({ chat, thread }: { chat: string; thread: string }) {
  const dock = useDock();
  const state = useStoreState();
  const containersVersion = state.containersVersion[chat] ?? 0;
  const handles = useRef(new Map<string, TerminalHandle>());
  const [cwds, setCwds] = useState<Record<string, string>>({});
  const [size, setSize] = useState(fontSize());
  const [running, setRunning] = useState<Container[] | null>(null);
  const [finding, setFinding] = useState(false);
  const [paused, setPaused] = useState(false);
  const [query, setQuery] = useState('');
  const root = useRef<HTMLDivElement>(null);
  const mine = dock.chat === chat;
  const shown = dock.open && mine;
  // §10.4: the key row is the compact axis, and a finger cannot send Ctrl- any other way.
  const compact = useAxis('compact');
  // On a phone the dock is full screen, whatever `full` says: the inline height a drag left behind
  // would win over the stylesheet and leave 285px of terminal under an on-screen keyboard.
  const full = dock.full || compact;
  // Collapsed, the dock is a strip with the shells' names: the way back is on it.
  const strip = dock.collapsed && mine && !dock.open;
  const report = (err: unknown) => toast(messageOf(err), 'error');

  // Running containers of the chat: what a new shell can be opened in.
  useEffect(() => {
    if (!shown) return;
    api.containers(chat).then((r) => setRunning(r.containers.filter((c) => c.state === 'running')), report);
  }, [chat, shown, containersVersion]);

  // The list as the service has it, every time the dock comes back.
  useEffect(() => {
    if (shown) void refreshShells(chat);
  }, [chat, shown]);

  // Over the page: Esc leaves it, unless the shell has the keys.
  useEffect(() => {
    if (!shown || !full) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape' && !(e.target instanceof HTMLElement && e.target.closest('.xterm'))) toggleFull();
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [shown, full]);
  useEffect(() => {
    if (shown) root.current?.querySelector('.tdock-tab.active')?.scrollIntoView?.({ block: 'nearest', inline: 'nearest' });
  }, [shown, dock.active, dock.logs]);

  if (strip) {
    const names = dock.shells.map((s) => terminalTitle(dock.shells, s) + (s.exited ? ' (exited)' : ''));
    return (
      <button type="button" className="tdock-collapsed" onClick={expandDock} data-tip="Show the terminals (Ctrl/⌘ `)">
        <TerminalIcon size={13} />
        <span>Terminal</span>
        {names.length > 0 && <span className="mono tdock-collapsed-names ellipsis">{names.join(' · ')}</span>}
        {dock.shells.some((s) => !s.exited) && <span className="tdock-dot" />}
        <ChevronUp size={14} />
      </button>
    );
  }
  if (!shown) return null;
  const shell = dock.logs ? null : (dock.shells.find((s) => s.id === dock.active) ?? null);
  const handle = () => (shell ? handles.current.get(shell.id) : undefined);

  const gripDown = (e: ReactPointerEvent<HTMLDivElement>) => {
    e.currentTarget.setPointerCapture(e.pointerId);
    const bottom = root.current?.getBoundingClientRect().bottom ?? 0;
    const move = (ev: PointerEvent) => dockHeight(bottom - ev.clientY);
    const up = () => {
      window.removeEventListener('pointermove', move);
      window.removeEventListener('pointerup', up);
    };
    window.addEventListener('pointermove', move);
    window.addEventListener('pointerup', up);
  };

  const selection = () => handle()?.term.getSelection() ?? '';

  async function copy() {
    const text = selection();
    if (!text) return toast('Nothing is selected in the terminal', 'info');
    await copyText(text).then(
      () => toast('Copied', 'ok'),
      () => toast('Could not copy', 'error'),
    );
  }

  async function paste() {
    const text = await navigator.clipboard.readText().catch(() => null);
    if (text == null) return toast('Could not read the clipboard — use Ctrl/⌘ V in the terminal', 'error');
    handle()?.paste(text);
    handle()?.focus();
  }

  /** The selection, as something to ask the model about. */
  function toChat() {
    const text = selection().trim();
    if (!text) return toast('Select the output first', 'info');
    putInComposer(thread, `\`\`\`\n${text}\n\`\`\``);
    toast('In the message box', 'ok');
    collapseDock();
  }

  function download() {
    const h = handle();
    if (!h) return;
    const buffer = h.term.buffer.active;
    const lines: string[] = [];
    for (let y = 0; y < buffer.length; y++) lines.push(buffer.getLine(y)?.translateToString(true) ?? '');
    const blob = new Blob([lines.join('\n')], { type: 'text/plain' });
    const a = document.createElement('a');
    a.href = URL.createObjectURL(blob);
    a.download = `shell-${shell?.name ?? 'container'}-${new Date().toISOString().slice(0, 16)}.log`;
    a.click();
    URL.revokeObjectURL(a.href);
  }

  function find(next: boolean) {
    const h = handle();
    if (!h || !query) return;
    const hit = next ? h.search.findNext(query, { incremental: true }) : h.search.findPrevious(query);
    if (!hit) toast('No more matches', 'info');
  }

  async function end(id: string, name: string) {
    if (dock.shells.find((s) => s.id === id)?.exited || (await confirm(`End the shell in ${name}? What runs in it is killed.`, 'End')))
      void closeShell(chat, id);
  }

  async function restart(name: string) {
    if (!(await confirm(`Restart the container ${name}? Its shells exit.`, 'Restart'))) return;
    try {
      await api.containerAction(chat, name, 'stop');
      await api.containerAction(chat, name, 'start');
      toast(`${name} restarted`, 'ok');
    } catch (err) {
      report(err);
    }
  }

  const empty = dock.shells.length === 0 && !dock.logs;

  return (
    <div ref={root} className={cx('tdock', full && 'full')} style={full ? undefined : { height: dock.height }} aria-label="Terminals">
      {!full && <div className="tdock-grip" onPointerDown={gripDown} data-tip="Drag to resize" />}
      <div className="tdock-tabs">
        <TerminalIcon size={13} className="tdock-mark" />
        <div className="tdock-tab-list">
          {dock.shells.map((s) => {
            const label = terminalTitle(dock.shells, s);
            const active = s.id === shell?.id;
            return (
              <span key={s.id} className={cx('tdock-tab', active && 'active')}>
                <button type="button" className="tdock-select" aria-pressed={active} onClick={() => activate(s.id)}>
                  <span className={cx('tdock-dot', s.exited && 'off')} data-tip={s.exited ? 'exited' : 'running'} />
                  {label}
                </button>
                <button
                  type="button"
                  className="tdock-x"
                  data-tip={s.exited ? 'Remove' : 'End the shell'}
                  aria-label={`Close ${label}`}
                  onClick={() => void end(s.id, label)}
                >
                  <X size={11} />
                </button>
              </span>
            );
          })}
        </div>
        <Menu
          label="Open a shell in a container"
          align="left"
          drop={full ? 'down' : 'up'}
          summary={
            <span className="icon-btn icon-btn-s" data-tip="New shell">
              <Plus size={14} />
            </span>
          }
        >
          {(running ?? []).length === 0 ? (
            <div className="menu-note">The agent&apos;s container starts the first time it runs a command.</div>
          ) : (
            (running ?? []).map((c) => (
              <button key={c.id} type="button" className="menu-item" onClick={() => void newShell(chat, c.name)}>
                <TerminalIcon size={13} /> <span className="mono">{c.name}</span>
                {c.role === 'workspace' && <span className="badge">agent</span>}
              </button>
            ))
          )}
        </Menu>
        {dock.logs && (
          <button type="button" className="tdock-tab active" aria-label="Back to terminals" onClick={hideLogs}>
            <ScrollText size={12} />
            <span className="mono">{dock.logs}</span>
          </button>
        )}
        <span className="tdock-tabs-fill" />
        {/* A chevron, not the diagonal arrows: those belong to full screen alone. */}
        <IconButton
          size="s"
          label="Collapse the dock — the shells go on (Ctrl/⌘ `)"
          icon={<ChevronDown size={15} />}
          onClick={collapseDock}
        />
      </div>

      <div className="tdock-bar">
        {shell ? (
          <>
            <span className={cx('tdock-state', shell.exited && 'off')}>{shell.exited ? 'exited' : 'live'}</span>
            <span className="mono tdock-name">{terminalTitle(dock.shells, shell)}</span>
            {cwds[shell.id] && (
              <span className="mono tdock-cwd ellipsis" data-tip={cwds[shell.id]}>
                :{cwds[shell.id]}
              </span>
            )}
            <span className="tdock-tools">
              {finding ? (
                <span className="tdock-find">
                  <input
                    className="input"
                    autoFocus
                    placeholder="Find in the output — Enter for the next, Esc to close"
                    value={query}
                    onChange={(e) => {
                      setQuery(e.target.value);
                      find(true);
                    }}
                    onKeyDown={(e) => {
                      if (e.key === 'Enter') {
                        e.preventDefault();
                        find(!e.shiftKey);
                      }
                      if (e.key === 'Escape') {
                        setFinding(false);
                        setQuery('');
                        handle()?.search.clearDecorations();
                      }
                    }}
                  />
                </span>
              ) : null}
              <IconButton
                size="s"
                label="Find in the output"
                icon={<Search size={14} />}
                active={finding}
                onClick={() => {
                  setFinding(!finding);
                  setQuery('');
                  handle()?.search.clearDecorations();
                }}
              />
              <IconButton size="s" label="Paste into the shell" icon={<Copy size={14} />} onClick={() => void paste()} />
              <IconButton size="s" label="Copy the selection" icon={<Check size={14} />} onClick={() => void copy()} />
              <IconButton size="s" label="Send the selection to the chat" icon={<MessageSquarePlus size={14} />} onClick={toChat} />
              <IconButton
                size="s"
                label="Clear"
                icon={<Eraser size={14} />}
                onClick={() => {
                  handle()?.term.clear();
                  handle()?.focus();
                }}
              />
              <IconButton size="s" label="Download what is on screen" icon={<Download size={14} />} onClick={download} />
              <IconButton
                size="s"
                label="Smaller text"
                icon={<span className="tdock-font">A−</span>}
                onClick={() => {
                  setFontSize(size - 1);
                  setSize(fontSize());
                }}
              />
              <IconButton
                size="s"
                label="Larger text"
                icon={<span className="tdock-font">A+</span>}
                onClick={() => {
                  setFontSize(size + 1);
                  setSize(fontSize());
                }}
              />
              {shell.exited ? (
                <IconButton
                  size="s"
                  label={`Open a new shell in ${shell.name}`}
                  icon={<RotateCcw size={14} />}
                  onClick={() => void newShell(chat, shell.name)}
                />
              ) : null}
              <Menu
                label="More"
                align="right"
                drop={full ? 'down' : 'up'}
                summary={
                  <span className="icon-btn icon-btn-s" data-tip="More">
                    <ChevronDown size={14} />
                  </span>
                }
              >
                <button type="button" className="menu-item" onClick={() => void newShell(chat, shell.name)}>
                  <Plus size={14} /> New shell in {shell.name}
                </button>
                <button type="button" className="menu-item" onClick={() => void restart(shell.name)}>
                  <RotateCcw size={14} /> Restart the container
                </button>
              </Menu>
            </span>
          </>
        ) : dock.logs ? (
          /* The logs are the container's own output, not a shell's: the bar says which. */
          <>
            <span className="tdock-state">logs</span>
            <span className="mono tdock-name">{dock.logs}</span>
          </>
        ) : (
          <span className="tdock-state">no shell open</span>
        )}
        <span className="tdock-tools-end">
          {dock.logs && (
            <button type="button" className="tdock-logbtn" onClick={() => setPaused((was) => !was)}>
              {paused ? 'Resume' : 'Pause'}
            </button>
          )}
          <IconButton
            size="s"
            label={full ? 'Back to the dock (Esc)' : 'Full screen'}
            icon={full ? <Minimize2 size={14} /> : <Maximize2 size={14} />}
            onClick={toggleFull}
          />
        </span>
      </div>

      <div className="tdock-body">
        {dock.logs ? (
          <ContainerLogs chat={chat} name={dock.logs} paused={paused} />
        ) : (
          <>
            {empty && (
              <div className="tdock-empty">
                {(running ?? []).length === 0 ? (
                  <p>No container is running. It starts the first time the agent runs a command.</p>
                ) : (
                  <>
                    <p>Open a shell in:</p>
                    {(running ?? []).map((c) => (
                      <button key={c.id} type="button" className="btn btn-default btn-s" onClick={() => void newShell(chat, c.name)}>
                        <TerminalIcon size={13} /> <span className="mono">{c.name}</span>
                        {c.role === 'workspace' && <span className="badge">agent</span>}
                      </button>
                    ))}
                  </>
                )}
              </div>
            )}
            {dock.shells.map((s) => (
              <ShellTerminal
                key={s.id}
                chat={chat}
                shell={s}
                active={s.id === dock.active}
                size={size}
                onHandle={(id, h) => {
                  if (h) handles.current.set(id, h);
                  else handles.current.delete(id);
                }}
                onCwd={(id, cwd) => setCwds((all) => (all[id] === cwd ? all : { ...all, [id]: cwd }))}
              />
            ))}
          </>
        )}
      </div>

      {/* §10.4: the keys a phone's keyboard does not have, above it. A mouse has none of these to
          reach for, so the row is the compact axis alone. */}
      {compact && shell && !dock.logs && (
        <KeyRow
          onKey={(seq) => {
            handle()?.term.input(seq);
            handle()?.focus();
          }}
        />
      )}
    </div>
  );
}
