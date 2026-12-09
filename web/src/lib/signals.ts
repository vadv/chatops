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

/** How the model the service turns to is doing, from what the threads saw of it.
 *
 *  The service does not keep a provider's health; its turns do. A thread that stopped with a
 *  `401`/`403` is the provider refusing, and one that stopped with anything else is the turn
 *  failing, which is not the provider's news. Nothing at all is the honest answer: an idle
 *  service has not been asked recently, and a green light nobody has earned means nothing. */
export type ProviderHealth = { kind: 'ok' | 'refused' | 'failed'; code?: string; at?: string } | null;

const REFUSED = /\b(401|403)\b/;

/** Older than a day is a memory, not a reading: the operator has moved on since. A thread with no
 *  readable timestamp cannot be dated, so it is kept rather than thrown away. */
export function staleFailure(t: ThreadMeta, now: number): boolean {
  const age = now - Date.parse(t.updated);
  return Number.isFinite(age) && age > 86_400_000;
}

export function providerHealth(threads: ThreadMeta[], provider: string | undefined, now = Date.now()): ProviderHealth {
  if (!provider) return null;
  let last: ProviderHealth = null;
  for (const t of threads) {
    // A thread that never named a model was on whatever the service turned to when it ran, so
    // it is evidence about the current default too; a thread that named another is not.
    if ((t.provider ?? '') && t.provider !== provider) continue;
    const error = t.last_error;
    if (t.status === 'running' || !error) continue;
    if (staleFailure(t, now)) continue;
    const refused = REFUSED.test(error);
    last = refused ? { kind: 'refused', code: error.match(REFUSED)?.[0], at: t.updated } : (last ?? { kind: 'failed', at: t.updated });
    if (refused) break;
  }
  return last;
}
