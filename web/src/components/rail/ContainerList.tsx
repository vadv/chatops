import { Play, Plus, ScrollText, Square, TerminalSquare } from 'lucide-react';
import { useState } from 'react';
import { api, messageOf } from '../../lib/api';
import { confirm } from '../../lib/confirm';
import { navigate } from '../../lib/router';
import { closeDrawer } from '../../lib/shell';
import { newShell, openDock, openSession, showLogs, useDock } from '../../lib/terminals';
import { toast } from '../../lib/toasts';
import type { Container, ShellInfo } from '../../lib/types';
import { Menu } from '../ui';

export function ContainerList({
  chat,
  containers,
  shells,
  thread,
  currentThread,
}: {
  chat: string;
  containers: Container[];
  shells: ShellInfo[];
  thread: string | null;
  currentThread?: string;
}) {
  const dock = useDock();
  const [busy, setBusy] = useState<string | null>(null);

  // The dock is mounted under a thread. Never leave a new session behind a drawer or in another chat.
  function reveal(action: () => void) {
    if (!thread) return;
    if (thread !== currentThread) navigate(`/t/${thread}`);
    closeDrawer();
    action();
  }

  async function change(name: string, action: 'start' | 'stop') {
    if (
      action === 'stop' &&
      !(await confirm(`Stop “${name}”? Running processes and terminals in this container will be interrupted.`, 'Stop container'))
    )
      return;
    setBusy(name);
    try {
      await api.containerAction(chat, name, action);
      toast(`${name} ${action === 'start' ? 'starting' : 'stopping'}`, 'ok');
    } catch (err) {
      toast(messageOf(err), 'error');
    } finally {
      setBusy(null);
    }
  }

  if (containers.length === 0) return <div className="rail-empty">No containers.</div>;
  return (
    <>
      {!thread && <p className="rail-empty">Open a thread to use terminals and logs.</p>}
      {containers.map((c) => {
        const running = c.state === 'running';
        const sessions = shells.filter((s) => s.name === c.name);
        return (
          <div className="rail-container" key={c.id}>
            <div className="rail-item">
              <button
                type="button"
                className="container-launch"
                disabled={!running || !thread}
                aria-label={running && thread ? `Open terminal in ${c.name}` : undefined}
                onClick={() => reveal(() => void openDock(chat, c.name))}
              >
                <span className={`container-dot${running ? ' running' : ''}`} aria-hidden="true" />
                <span className="container-info">
                  <strong className="ellipsis" data-tip={c.image}>
                    {c.name}
                  </strong>
                  <span>
                    {c.status || c.state}
                    {c.ports.map((p) => (
                      <span key={p}> :{p}</span>
                    ))}
                  </span>
                </span>
                {running && thread && (
                  <span className="container-open">
                    <TerminalSquare size={15} aria-hidden="true" />
                    <span>Terminal</span>
                  </span>
                )}
              </button>
              <Menu label={`Actions for ${c.name}`}>
                {thread && (
                  <button type="button" className="menu-item" onClick={() => reveal(() => showLogs(chat, c.name))}>
                    <ScrollText size={14} /> View logs
                  </button>
                )}
                <button
                  type="button"
                  className="menu-item"
                  disabled={busy !== null}
                  onClick={() => void change(c.name, running ? 'stop' : 'start')}
                >
                  {running ? (
                    <>
                      <Square size={14} /> Stop container
                    </>
                  ) : (
                    <>
                      <Play size={14} /> Start container
                    </>
                  )}
                </button>
              </Menu>
            </div>
            {thread && sessions.length > 0 && (
              <div className="container-sessions">
                {sessions.map((s, i) => (
                  <button
                    type="button"
                    key={s.id}
                    aria-current={
                      thread === currentThread && dock.open && dock.chat === chat && !dock.logs && dock.active === s.id ? 'true' : undefined
                    }
                    aria-label={`Terminal ${i + 1} in ${c.name}${s.exited ? ', exited' : ''}`}
                    onClick={() => reveal(() => void openSession(chat, s.id))}
                  >
                    <TerminalSquare size={13} /> Terminal {i + 1}
                    {s.exited && <span>Exited</span>}
                  </button>
                ))}
                {running && (
                  <button
                    type="button"
                    className="rail-link"
                    aria-label={`New terminal in ${c.name}`}
                    onClick={() => reveal(() => void newShell(chat, c.name))}
                  >
                    <Plus size={13} /> New terminal
                  </button>
                )}
              </div>
            )}
          </div>
        );
      })}
    </>
  );
}
