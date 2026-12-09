// Whether what the screen shows can be trusted right now, and what to say when it cannot.

/** How long a dropped event stream still reads as "reconnecting" before the screen has to be
 *  named for what it then is: a snapshot of some earlier minute. Streams are pinged every 15s, so
 *  half a minute without them means the data on screen is already behind the service, and the
 *  operator is better off knowing its age than being shown a spinner. */
export const LOST_AFTER = 30_000;

export type Stream = {
  /** Whether the service-wide event stream is connected right now. */
  up: boolean;
  /** When that last changed — the outage clock. */
  changedAt: number;
  /** When a full read of the service's state last finished; 0 before the first one. */
  readAt: number;
};

export type Fresh = { kind: 'ok' } | { kind: 'reconnecting'; forMs: number } | { kind: 'lost'; forMs: number; dataAt: number };

/** Healthy means silent. An indicator that is always on is one people train themselves not to see,
 *  and then it says nothing at the moment it is there for. */
export function freshness(s: Stream, now = Date.now()): Fresh {
  if (s.up) return { kind: 'ok' };
  const forMs = Math.max(0, now - s.changedAt);
  return forMs > LOST_AFTER ? { kind: 'lost', forMs, dataAt: s.readAt } : { kind: 'reconnecting', forMs };
}
