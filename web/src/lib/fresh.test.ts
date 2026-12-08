import { describe, expect, it } from 'vitest';
import { LOST_AFTER, freshness } from './fresh';

const T = 1_700_000_000_000;

describe('freshness', () => {
  it('says nothing while the stream is connected', () => {
    // A service with no news is a quiet service: the stream being open is the promise, so silence
    // must not be reported as staleness.
    expect(freshness({ up: true, changedAt: T - 10 * 60_000, readAt: T - 10 * 60_000 }, T)).toEqual({ kind: 'ok' });
  });

  it('calls a fresh drop a reconnect', () => {
    // Half a minute of outage is past the point where a spinner is the honest answer.
    expect(freshness({ up: false, changedAt: T - 20_000, readAt: T - 9 * 60_000 }, T)).toEqual({
      kind: 'reconnecting',
      forMs: 20_000,
    });
  });

  it('calls a long drop a screen of old data, and says how old', () => {
    expect(freshness({ up: false, changedAt: T - 5 * 60_000, readAt: T - 9 * 60_000 }, T)).toEqual({
      kind: 'lost',
      forMs: 5 * 60_000,
      dataAt: T - 9 * 60_000,
    });
  });

  it('flips at the boundary and never runs backwards', () => {
    const stream = { up: false, changedAt: T, readAt: T };
    expect(freshness(stream, T + LOST_AFTER).kind).toBe('reconnecting');
    expect(freshness(stream, T + LOST_AFTER + 1).kind).toBe('lost');
    expect(freshness({ ...stream, changedAt: T + 10_000 }, T)).toEqual({ kind: 'reconnecting', forMs: 0 });
  });
});
