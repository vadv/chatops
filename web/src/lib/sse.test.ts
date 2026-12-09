// The stream is the only writer of a thread's blocks, so failing to open it decides what the
// page shows. A reason the service gave has to reach the screen — and must not be retried into
// an endless "Opening thread…", which reads as an empty thread rather than a broken one.

import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { openStream } from './sse';

const failWith = (status: number, body: string | null) => {
  const fetcher = vi.fn(async () =>
    body === null
      ? new Response('bad gateway', { status })
      : new Response(body, { status, headers: { 'Content-Type': 'application/json' } }),
  );
  vi.stubGlobal('fetch', fetcher);
  return fetcher;
};

/** Open a stream, collect what it reports, and let the backoff run for `ms` of fake time. */
async function watch(status: number, body: string | null, ms: number) {
  const fetcher = failWith(status, body);
  const seen: Array<[string, boolean | undefined]> = [];
  // Held outside the executor: the test decides when to stop, so a failure that retries is
  // allowed to keep retrying for the whole window instead of being cut off by the harness.
  let close = () => {};
  const first = new Promise<void>((resolve) => {
    close = openStream('/threads/t/stream', {
      onEvent: () => {},
      onFail: (message, terminal) => {
        seen.push([message, terminal]);
        resolve();
      },
    });
  });
  await vi.advanceTimersByTimeAsync(0);
  await first;
  await vi.advanceTimersByTimeAsync(ms);
  close();
  return { seen, calls: fetcher.mock.calls.length };
}

beforeEach(() => {
  vi.useFakeTimers();
});

afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

describe('openStream', () => {
  it('reports a reason the service gave and does not retry it', async () => {
    const { seen, calls } = await watch(
      500,
      JSON.stringify({ error: { code: 'internal', message: 'block #102 has no result' } }),
      120_000,
    );
    expect(seen).toEqual([['block #102 has no result', true]]);
    expect(calls).toBe(1);
  });

  it('retries a bare status it has no reason for', async () => {
    const { seen, calls } = await watch(502, null, 120_000);
    // Nothing to say about a bare status, so it keeps trying rather than giving up on one.
    expect(seen[0]).toEqual(['stream failed (502)', undefined]);
    expect(seen.length).toBeGreaterThan(1);
    expect(calls).toBeGreaterThan(1);
  });
});