// The context readout under the composer: the window belongs to the provider the thread asks,
// so switching the provider must re-read it — otherwise the chip keeps the old server's window
// (a qwen4 thread showing the default's 1.0M instead of its own 262k).

import { render, screen, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ContextBreakdown, useContextReport } from './ContextInfo';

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

// The fold row: the button has to read as a button, and the fact about the three verbatim turns
// belongs in its tooltip rather than in a sentence nobody reads beside it.
describe('ContextBreakdown', () => {
  const report = {
    window: 262_144,
    estimated: 7003,
    reply: 32_000,
    reported: 66_600,
    parts: { system: 2972, tools: 9150, digest: 0, user: 186, assistant: 2684, reasoning: 21700, tool_calls: 2040, tool_results: 28800 },
    whole_turns: 5,
    foldable: true,
  } as never;

  // One closing band: the estimate's numbers on the left, the action on the right, and the accent
  // only when the window is the thing to watch — the same four fifths the status line uses.
  it('puts the action beside the estimate, and raises the accent only under pressure', () => {
    const { rerender } = render(<ContextBreakdown report={report} thread="t1" />);
    const button = screen.getByRole('button', { name: 'Compact' });
    expect((button as HTMLElement).dataset.tip).toContain('newest three turns stay verbatim');
    // 7003 of 262144 is nowhere near full: a bordered button, not an island of accent.
    expect(button.className).not.toContain('btn-primary');
    expect(screen.getByText(/32\.0k kept free for the reply/)).toBeTruthy();

    const full = { ...(report as object), estimated: 230_000 } as never;
    rerender(<ContextBreakdown report={full} thread="t1" />);
    expect(screen.getByRole('button', { name: 'Compact' }).className).toContain('btn-primary');
  });

  // The service refuses a fold on a thread younger than the verbatim tail; the button has to stop
  // inviting that press and say what it waits for, in the same numbers the refusal will use.
  it('does not invite a fold that can only be refused', () => {
    const young = { ...(report as object), foldable: false, whole_turns: 2 } as never;
    render(<ContextBreakdown report={young} thread="t1" />);
    const button = screen.getByRole('button', { name: 'Compact' }) as HTMLButtonElement;
    expect(button.disabled).toBe(true);
    expect(button.dataset.tip).toContain('2 whole turns after the digest');
  });
});
