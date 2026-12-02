// The containers of a chat as the operator sees them: what runs, on what image, with
// which ports; start, stop, remove, and the log while it runs.

import { Globe, Play, RefreshCw, ScrollText, Square, Terminal, Trash2, TriangleAlert } from 'lucide-react';
import { copyText } from '../../lib/clipboard';
import { openDock } from '../../lib/terminals';
import { useCallback, useEffect, useState } from 'react';
import { api, messageOf } from '../../lib/api';
import { confirm } from '../../lib/confirm';
import { cx } from '../../lib/cx';
import { useStoreState } from '../../lib/store';
import { toast } from '../../lib/toasts';
import type { Container, EngineStatus } from '../../lib/types';
import { Button, IconButton, Spinner } from '../ui';

const STATE: Record<string, string> = {
  running: 'running',
  exited: 'exited',
  created: 'created',
  restarting: 'restarting',
  paused: 'paused',
  removing: 'removing',
  dead: 'dead',
};

interface View {
  containers: Container[];
  engine: EngineStatus;
}

export function ContainersPanel({ chat, bare }: { chat: string; /** Without the panel around it, inside a drawer. */ bare?: boolean }) {
  const state = useStoreState();
  const version = state.containersVersion[chat] ?? 0;
  const [view, setView] = useState<View | null>(null);
  const [open, setOpen] = useState<string | null>(null);
  const [logs, setLogs] = useState<Record<string, string>>({});
  const [busy, setBusy] = useState<string | null>(null);

  const refresh = useCallback(async () => {
    try {
      setView(await api.containers(chat));
    } catch (err) {
      toast(messageOf(err), 'error');
    }
  }, [chat]);

  // Once per chat, and again whenever something happened to a container (debounced:
  // one build streams a dozen events).
  useEffect(() => {
    const timer = setTimeout(() => void refresh(), version ? 300 : 0);
    return () => clearTimeout(timer);
  }, [chat, version, refresh]);

  // The open container's log, kept fresh while it is open.
  useEffect(() => {
    if (!open) return;
    let timer: ReturnType<typeof setTimeout> | undefined;
    let stopped = false;
    const load = async () => {
      try {
        const r = await api.containerLogs(chat, open, 200);
        if (!stopped) setLogs((all) => ({ ...all, [open]: r.logs }));
      } catch {
        /* the next round tries again */
      }
      if (!stopped) timer = setTimeout(load, 2000);
    };
    void load();
    return () => {
      stopped = true;
      clearTimeout(timer);
    };
  }, [chat, open]);

  async function act(name: string, action: 'start' | 'stop' | 'remove') {
    if (action === 'remove' && !(await confirmRemove(name))) return;
    setBusy(`${name}:${action}`);
    try {
      await api.containerAction(chat, name, action);
      if (action === 'remove') {
        if (open === name) setOpen(null);
        toast(`“${name}” removed`, 'ok');
      } else toast(`“${name}” ${action === 'stop' ? 'stopping' : 'starting'}`, 'ok');
      await refresh();
    } catch (err) {
      toast(messageOf(err), 'error');
    } finally {
      setBusy(null);
    }
  }

  const containers = view?.containers ?? [];
  const engine = view?.engine;
  const running = containers.filter((c) => c.state === 'running').length;

  const body = (
    <>
      {engine && !engine.ok && (
        <div className="notice warn" role="status">
          <TriangleAlert size={14} />
          <div>
            <strong>Docker is not reachable</strong>
            <p>{engine.error}</p>
            <p className="muted">
              Nothing can be built or run until the engine answers. The service looks for it at {engine.host ?? 'the default socket'}.
            </p>
          </div>
        </div>
      )}
      {engine?.ok && containers.length === 0 && (
        <div className="empty slim">
          <div className="empty-icon">
            <Terminal size={18} />
          </div>
          <h3>Nothing on the engine yet</h3>
          <p>
            The agent&apos;s own <code>workspace</code> container appears the first time it runs a command; services come from{' '}
            <code>container_run</code>.
          </p>
        </div>
      )}
      {containers.length > 0 && (
        <ul className="plain-list ctr-list">
          {containers.map((c) => {
            const isOpen = open === c.name;
            const isBusy = busy?.startsWith(`${c.name}:`);
            return (
              <li key={c.name} className={cx('ctr', isOpen && 'open')}>
                <div className={cx('ctr-row', `is-${c.state}`)}>
                  <span className={cx('dot', STATE[c.state] ?? 'idle')} aria-hidden="true" />
                  <button
                    type="button"
                    className="ctr-name mono ellipsis"
                    onClick={() => setOpen(isOpen ? null : c.name)}
                    data-tip={c.name}
                    aria-expanded={isOpen}
                  >
                    {c.name}
                  </button>
                  {c.role === 'workspace' && (
                    <span className="badge" data-tip="The agent's own container: the chat's folder at /workspace">
                      <Terminal size={11} /> agent
                    </span>
                  )}
                  <span className="ctr-image mono ellipsis" data-tip={c.image}>
                    {c.image}
                  </span>
                  <span className="ctr-flags">
                    {c.workspace && (
                      <span className="flag" data-tip="The chat's folder is mounted at /workspace">
                        /workspace
                      </span>
                    )}
                    {c.internet && (
                      <span className="flag" data-tip="May reach the internet">
                        <Globe size={11} />
                      </span>
                    )}
                    {c.ports.map((p) => (
                      <span key={p} className="flag mono num" data-tip="Published on this machine">
                        :{p}
                      </span>
                    ))}
                    {c.secrets.length > 0 && (
                      <span className="flag" data-tip={c.secrets.join(', ')}>
                        {c.secrets.length} secret{c.secrets.length > 1 ? 's' : ''}
                      </span>
                    )}
                  </span>
                  <span className="ctr-actions">
                    {c.state === 'running' && (
                      <IconButton size="s" label="Open a shell" icon={<Terminal size={13} />} onClick={() => void openDock(chat, c.name)} />
                    )}
                    <IconButton
                      size="s"
                      label={isOpen ? 'Hide' : 'Log and details'}
                      active={isOpen}
                      icon={<ScrollText size={13} />}
                      onClick={() => setOpen(isOpen ? null : c.name)}
                    />
                    {c.state === 'running' ? (
                      <IconButton
                        size="s"
                        label="Stop"
                        icon={isBusy ? <Spinner size={12} /> : <Square size={12} />}
                        onClick={() => void act(c.name, 'stop')}
                      />
                    ) : (
                      <IconButton
                        size="s"
                        label="Start"
                        icon={isBusy ? <Spinner size={12} /> : <Play size={12} />}
                        onClick={() => void act(c.name, 'start')}
                      />
                    )}
                    <IconButton
                      size="s"
                      danger
                      label="Remove"
                      icon={isBusy ? <Spinner size={12} /> : <Trash2 size={13} />}
                      onClick={() => void act(c.name, 'remove')}
                    />
                  </span>
                </div>
                {isOpen && (
                  <div className="ctr-detail">
                    <dl className="facts">
                      <dt>state</dt>
                      <dd>{c.status || c.state}</dd>
                      <dt>image</dt>
                      <dd className="mono">{c.image}</dd>
                      {c.command && (
                        <>
                          <dt>command</dt>
                          <dd className="mono">{c.command}</dd>
                        </>
                      )}
                      {c.exit_code !== null && (
                        <>
                          <dt>exit code</dt>
                          <dd className="num">{c.exit_code}</dd>
                        </>
                      )}
                      <dt>id</dt>
                      <dd className="mono">{c.id}</dd>
                      {c.thread && (
                        <>
                          <dt>started by</dt>
                          <dd className="mono">{c.thread.slice(-6)}</dd>
                        </>
                      )}
                    </dl>
                    <pre className="tool-pre ctr-log">{logs[c.name] ?? 'Loading the log…'}</pre>
                    <div className="row-actions">
                      <Button
                        size="s"
                        onClick={() =>
                          void api
                            .containerLogs(chat, c.name, 5000)
                            .then((r) => copyText(r.logs))
                            .then(
                              () => toast('Log copied', 'ok'),
                              () => toast('Could not copy', 'error'),
                            )
                        }
                      >
                        Copy log
                      </Button>
                    </div>
                  </div>
                )}
              </li>
            );
          })}
        </ul>
      )}
      {engine?.ok && !bare && (
        <p className="panel-note">
          Docker {engine.version ?? ''} · every container of this chat is on its own network; ports are published on 127.0.0.1.
        </p>
      )}
    </>
  );

  return (
    <>
      {bare ? (
        body
      ) : (
        <section className="panel">
          <div className="panel-head">
            <h2>
              Containers <span className="panel-count num">{containers.length ? `${running}/${containers.length}` : '0'}</span>
            </h2>
            <IconButton label="Refresh" icon={<RefreshCw size={14} />} onClick={() => void refresh()} />
          </div>
          {body}
        </section>
      )}
    </>
  );
}

const confirmRemove = (name: string) => confirm(`Remove “${name}”? What it wrote inside itself goes with it; volumes stay.`, 'Remove');
