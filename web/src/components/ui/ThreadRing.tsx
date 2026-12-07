// A chat at a glance: one arc per open thread, colored by what that thread is to the operator —
// violet a question waits for an answer, red a turn stopped with an error, amber work in
// progress, grey quiet. The urgent arcs start at the top and run clockwise; the badge counts the
// threads with news since the operator last looked.

import { cx } from '../../lib/cx';
import { isUnread, SIGNAL_ORDER, threadSignal, type Seen } from '../../lib/signals';
import type { ThreadMeta } from '../../lib/types';

/** Room between two arcs, in pathLength units (the ring is 100). */
const GAP = 8;

export function ThreadRing({ threads, seen }: { threads: ThreadMeta[]; seen: Seen }) {
  // A closed thread is archived: it is neither an arc nor news, whatever arrived after it closed.
  const open = threads.filter((t) => t.status !== 'closed');
  const arcs = open
    .map((t) => ({ id: t.id, signal: threadSignal(t, seen) }))
    .sort((a, b) => SIGNAL_ORDER[a.signal] - SIGNAL_ORDER[b.signal]);
  const unread = open.filter((t) => isUnread(t, seen)).length;
  const n = arcs.length;
  const gap = n > 1 ? GAP : 0;
  const len = n > 0 ? (100 - n * gap) / n : 0;
  return (
    <span className="chat-ring" aria-hidden="true">
      <svg viewBox="0 0 20 20" width="18" height="18">
        {n === 0 && <circle className="ring-arc idle" cx="10" cy="10" r="8" pathLength="100" fill="none" />}
        {arcs.map(({ id, signal }, i) => (
          <circle
            key={id}
            className={cx('ring-arc', signal)}
            cx="10"
            cy="10"
            r="8"
            pathLength="100"
            fill="none"
            strokeDasharray={`${len} ${100 - len}`}
            strokeDashoffset={-(i * (len + gap))}
            transform="rotate(-90 10 10)"
          />
        ))}
      </svg>
      {unread > 0 && <span className="ring-badge num">{unread}</span>}
    </span>
  );
}
