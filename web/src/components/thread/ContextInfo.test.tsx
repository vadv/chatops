// The context readout under the composer: the window belongs to the provider the thread asks,
// so switching the provider must re-read it — otherwise the chip keeps the old server's window
// (a qwen4 thread showing the default's 1.0M instead of its own 262k).

import { render, screen, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { useContextReport } from './ContextInfo';

type Call = [RequestInfo | URL, RequestInit | undefined];
const calls = () => (fetch as unknown as { mock: { calls: Call[] } }).mock.calls;
const contextGets = () => calls().filter(([u, i]) => (!i?.method || i.method === 'GET') && String(u).endsWith('/context'));

function Probe({ provider }: { provider: string | null }) {
  const report = useContextReport('t1', false, 1, provider);
  return <div data-testid="win">{report ? report.window : 'none'}</div>;
}

let served = 0;
beforeEach(() => {
  localStorage.setItem('chat.key', 'k');
  served = 0;
  vi.stubGlobal(
    'fetch',
    vi.fn((input: RequestInfo | URL) => {
      const url = String(input);
      if (url.endsWith('/context')) {
        served += 1;
        // The first read is the old server's window; the next is the new server's.
        const window = served === 1 ? 1_048_576 : 262_144;
        return new Response(JSON.stringify({ window, estimated: 7003, parts: {} }), { status: 200 });
      }
      throw new Error(`unexpected ${url}`);
    }),
  );
});
afterEach(() => vi.unstubAllGlobals());

describe('useContextReport', () => {
  it('re-reads the window when the thread switches provider', async () => {
    const { rerender } = render(<Probe provider="glm-5.4" />);
    await waitFor(() => expect(screen.getByTestId('win').textContent).toBe('1048576'));
    expect(contextGets()).toHaveLength(1);

    rerender(<Probe provider="qwen4" />);
    await waitFor(() => expect(screen.getByTestId('win').textContent).toBe('262144'));
    expect(contextGets().length).toBeGreaterThanOrEqual(2);
  });

  it('does not re-read on an unrelated rerender with the same provider', async () => {
    const { rerender } = render(<Probe provider="qwen4" />);
    await waitFor(() => expect(contextGets()).toHaveLength(1));
    rerender(<Probe provider="qwen4" />);
    // Give any stray effect a chance to run; the count must stay at one.
    await new Promise((r) => {
      setTimeout(r, 20);
    });
    expect(contextGets()).toHaveLength(1);
  });
});
