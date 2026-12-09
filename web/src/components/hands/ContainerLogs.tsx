// A container's own output, in the dock beside the shells (ui-redesign §3): a container row in
// the rail asks for its logs, and they come here rather than into a panel of their own.
//
// It polls rather than streams: `containerLogs` returns the last N lines, and a build streams a
// dozen events, so one request every two seconds is what the panels already do. A container that
// stops writing costs nothing more than the request.

import { useEffect, useRef, useState } from 'react';
import { api } from '../../lib/api';

const EVERY_MS = 2000;
const LINES = 400;

export function ContainerLogs({
  chat,
  name,
  paused,
}: {
  chat: string;
  name: string;
  /** The dock's Pause: a paused log stops asking. */ paused: boolean;
}) {
  const [logs, setLogs] = useState<string | null>(null);
  const body = useRef<HTMLPreElement>(null);
  // Whether the operator had scrolled up to read something: a new line must not yank them back.
  const held = useRef(false);

  useEffect(() => {
    setLogs(null);
    held.current = false;
    if (paused) return;
    let stopped = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const load = async () => {
      try {
        const r = await api.containerLogs(chat, name, LINES);
        if (!stopped) setLogs(r.logs);
      } catch {
        /* the next round tries again */
      }
      if (!stopped) timer = setTimeout(load, EVERY_MS);
    };
    void load();
    return () => {
      stopped = true;
      clearTimeout(timer);
    };
  }, [chat, name, paused]);

  useEffect(() => {
    const el = body.current;
    if (el && !held.current) el.scrollTop = el.scrollHeight;
  }, [logs]);

  return (
    <div className="tdock-logs">
      <pre
        ref={body}
        className="tdock-log"
        role="log"
        aria-label={`Logs of ${name}`}
        onScroll={(e) => {
          const el = e.currentTarget;
          held.current = el.scrollHeight - el.scrollTop - el.clientHeight > 24;
        }}
      >
        {logs === null ? 'Loading…' : logs.trim() === '' ? 'Nothing printed yet.' : logs}
      </pre>
    </div>
  );
}
