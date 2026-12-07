// What a thread means to the operator at a glance, and what counts as unread.

import type { ThreadMeta } from './types';

/** The last event of each thread the operator has seen, by thread id. */
export type Seen = Record<string, number>;

/** News since the operator last looked at the thread. A thread seen for the first time counts as
 *  read up to its last event (the store seeds it when it loads), so history is not a wall of
 *  badges; a thread that appears later starts unread. */
export function isUnread(thread: ThreadMeta, seen: Seen): boolean {
  return thread.last_seq > (seen[thread.id] ?? 0);
}

export type Signal = 'waiting' | 'error' | 'running' | 'unread' | 'idle';

/** The one thing to say about a thread, the most urgent first: a question waiting for the
 *  operator, a turn that stopped with an error, work in progress, news, nothing. An error stays
 *  until the thread's next turn clears it. */
export function threadSignal(thread: ThreadMeta, seen: Seen): Signal {
  if (thread.status === 'closed') return 'idle';
  if (thread.waiting_for_user) return 'waiting';
  if (thread.status !== 'running' && thread.last_error) return 'error';
  if (thread.status === 'running') return 'running';
  if (isUnread(thread, seen)) return 'unread';
  return 'idle';
}

/** The urgent arcs start at the top of the ring and run clockwise. */
export const SIGNAL_ORDER: Record<Signal, number> = { waiting: 0, error: 1, running: 2, unread: 3, idle: 4 };

const SEEN_KEY = 'chat.seen';

/** What this browser has read survives a reload; an unreadable store starts empty. */
export function loadSeen(): Seen {
  try {
    return JSON.parse(localStorage.getItem(SEEN_KEY) ?? '{}') ?? {};
  } catch {
    return {};
  }
}

export function saveSeen(seen: Seen): void {
  try {
    localStorage.setItem(SEEN_KEY, JSON.stringify(seen));
  } catch {
    // A full or forbidden storage costs the badges across reloads, nothing more.
  }
}
