// The two sections an operator reads first: what waits for them, and what is working right now —
// both across every chat, not only the open one (ui-redesign §5.2). Empty, they are not drawn.

import { CircleHelp, Square, X } from 'lucide-react';
import { memo, useState, type ReactNode } from 'react';
import { stopThread } from '../../lib/actions';
import { cx } from '../../lib/cx';
import { age, stopwatch } from '../../lib/format';
import { phaseLabel } from '../../lib/phases';
import { navigate } from '../../lib/router';
import { staleFailure } from '../../lib/signals';
import type { State } from '../../lib/store';
import type { ThreadMeta } from '../../lib/types';
import { useNow } from '../ui';

/** The HTTP status of a failed turn, when the service named one: 401 out of a provider's answer. */
function codeOf(error: string): string | null {
  return /\b([45]\d{2})\b/.exec(error)?.[1] ?? null;
}

const AttentionRow = memo(function AttentionRow({ thread, chat }: { thread: ThreadMeta; chat?: string }) {
  // The row mounts when the turn starts and leaves the list when it ends, so the moment it mounts
  // is the moment the turn started — as long as the page was open for it. A turn already running
  // when the page loads counts from the load; the rail has no earlier start to read.
  const [start] = useState(() => Date.now());
  const now = useNow(1000, thread.status === 'running');
  const running = thread.status === 'running';
  const waiting = Boolean(thread.waiting_for_user);
  const failed = thread.status !== 'running' && Boolean(thread.last_error);
  return (
    <div className={cx('rail-row', running && 'is-running', waiting && 'is-waiting', failed && 'is-failed')}>
      <button type="button" className="rail-row-link" onClick={() => navigate(`/t/${thread.id}`)} data-tip={thread.title || 'untitled'}>
        <span className="rail-mark" aria-hidden="true">
          {waiting ? <CircleHelp size={13} /> : failed ? <X size={13} /> : running ? <span className="pulse" /> : null}
        </span>
        <span className={cx('rail-name', 'ellipsis')}>{thread.title || <em>untitled</em>}</span>
        {chat && <span className="rail-chat ellipsis">{chat}</span>}
        <span className="rail-state">
          {running ? (
            <>
              <span className="rail-phase">{phaseLabel(thread.phase)}</span>
              <span className="num rail-timer">{stopwatch(now - start)}</span>
            </>
          ) : waiting ? (
            <span className="rail-phase wait">waiting</span>
          ) : failed ? (
            <>
              {thread.last_error && codeOf(thread.last_error) && <span className="num">{codeOf(thread.last_error)}</span>}
              <span className="rail-age num">{age(thread.updated)}</span>
            </>
          ) : null}
        </span>
      </button>
      {/* The question itself, so the operator can answer without opening the thread. */}
      {waiting && <div className="rail-ask ellipsis">{thread.waiting_for_user?.question}</div>}
      {running && (
        <button type="button" className="rail-stop" aria-label="Stop this turn" onClick={() => void stopThread(thread.id)}>
          <Square size={11} />
        </button>
      )}
    </div>
  );
});

function Section({ label, count, rows }: { label: string; count: number; rows: ReactNode }) {
  return (
    <section className="side-section">
      <h3 className="side-heading">
        {label} <span className="side-count num">{count}</span>
      </h3>
      {rows}
    </section>
  );
}

export function Attention({ state }: { state: State }) {
  const titles = new Map(state.chats.map((c) => [c.id, c.title]));
  const all = Object.values(state.threads);
  // A failure older than a day is a memory, not something waiting — the rule `providerHealth`
  // keeps. Without it every abandoned failed thread piles up at the top of the rail.
  const now = useNow(60_000, all.length > 0);
  const needs = all.filter(
    (t) => t.status !== 'closed' && (t.waiting_for_user || (t.status !== 'running' && t.last_error && !staleFailure(t, now))),
  );
  const running = all.filter((t) => t.status === 'running');

  // Both sections empty is the usual case: drawing two grey headings would be a wall of nothing.
  if (needs.length === 0 && running.length === 0) return null;

  return (
    <>
      {needs.length > 0 && (
        <Section
          label="Needs you"
          count={needs.length}
          rows={needs.map((t) => (
            <AttentionRow key={t.id} thread={t} chat={titles.get(t.chat)} />
          ))}
        />
      )}
      {running.length > 0 && (
        <Section
          label="Running"
          count={running.length}
          rows={running.map((t) => (
            <AttentionRow key={t.id} thread={t} chat={titles.get(t.chat)} />
          ))}
        />
      )}
    </>
  );
}
