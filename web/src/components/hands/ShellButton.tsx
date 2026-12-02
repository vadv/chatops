// A shell in the chat's container, one click from the thread's header: the running
// containers of the chat, each opening a terminal in the page.

import { ChevronDown, Terminal } from 'lucide-react';
import { useEffect, useState } from 'react';
import { api, messageOf } from '../../lib/api';
import { useStoreState } from '../../lib/store';
import { toast } from '../../lib/toasts';
import type { Container } from '../../lib/types';
import { Menu } from '../ui';
import { openDocuments } from './Documents';
import { openDock } from '../../lib/terminals';

export function ShellButton({ chat }: { chat: string }) {
  const state = useStoreState();
  const version = state.containersVersion[chat] ?? 0;
  const [containers, setContainers] = useState<Container[] | null>(null);

  // Fresh whenever the menu opens, and whenever anything happened to a container.
  async function refresh() {
    try {
      const r = await api.containers(chat);
      setContainers(r.containers);
      if (!r.engine.ok) toast(r.engine.error ?? 'Docker is not reachable', 'error');
    } catch (err) {
      toast(messageOf(err), 'error');
    }
  }
  // After the first look, every change to a container brings the list up to date.
  useEffect(() => {
    if (containers !== null) void refresh();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [version]);

  // The agent's own container first, then the rest by name.
  const running = (containers ?? [])
    .filter((c) => c.state === 'running')
    .sort((a, b) => Number(b.role === 'workspace') - Number(a.role === 'workspace') || a.name.localeCompare(b.name));
  const stopped = (containers ?? []).filter((c) => c.state !== 'running');

  return (
    <>
      <Menu
        label="Shell in a container"
        onOpen={() => void refresh()}
        summary={
          <span className="btn btn-ghost btn-s">
            <Terminal size={15} />
            <span className="tb-label">Shell</span>
            <ChevronDown size={12} className="chev" />
          </span>
        }
      >
        {containers === null ? (
          <div className="menu-note">Loading…</div>
        ) : running.length === 0 ? (
          <div className="menu-note">Nothing is running. The agent&apos;s own container starts the first time it runs a command.</div>
        ) : (
          running.map((c) => (
            <button key={c.name} type="button" className="menu-item" onClick={() => void openDock(chat, c.name)}>
              <Terminal size={13} />
              <span className="mono">{c.name}</span>
              {c.role === 'workspace' && <span className="badge">agent</span>}
            </button>
          ))
        )}
        {stopped.length > 0 && <div className="menu-note">{stopped.map((c) => c.name).join(', ')} — not running</div>}
        <button type="button" className="menu-item" onClick={() => openDocuments('containers')}>
          All containers…
        </button>
      </Menu>
    </>
  );
}
