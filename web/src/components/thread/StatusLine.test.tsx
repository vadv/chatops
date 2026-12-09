// The status line: what it says about the model when there is none, and how the four parts of
// the window are split. Both are the numbers an operator acts on, so both are pinned.
import { cleanup, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import { CacheBreakdown, cacheShare, cacheTotals, contextParts, modelState, StatusLine } from './StatusLine';

afterEach(cleanup);

describe('modelState', () => {
  it('names the server the thread follows when it has chosen none', () => {
    expect(modelState(null, ['local', 'remote'], 'local')).toEqual({ kind: 'ok', name: 'local' });
  });

  it('is the one fault that stops sending when there is no server to follow either', () => {
    expect(modelState(null, ['local'], '')).toEqual({ kind: 'none' });
    expect(modelState(null, [], '')).toEqual({ kind: 'none' });
  });

  it('says so when the thread names a server that is gone', () => {
    expect(modelState('retired', ['local'], 'local')).toEqual({ kind: 'bad', name: 'retired', why: 'gone' });
  });
});

describe('contextParts', () => {
  const report = {
    estimated: 100,
    window: 200,
    reply: 10,
    reported: null,
    parts: { instructions: 20, tools: 5, digest: 30, user: 10, assistant: 20, reasoning: 0, calls: 5, results: 10 },
  } as never;

  it('is the system prompt, the digest, the log and the tail, in that order', () => {
    const parts = contextParts(report, [{ kind: 'user' }, { kind: 'assistant' }, { kind: 'user' }, { kind: 'assistant' }]);
    expect(parts.map((p) => [p.label, p.tokens])).toEqual([
      ['system', 25],
      ['digest', 30],
      ['log', 23],
      ['tail', 23],
    ]);
  });

  it('puts every turn in the tail when there is only one', () => {
    const parts = contextParts(report, [{ kind: 'user' }, { kind: 'assistant' }]);
    expect(parts[2].tokens).toBe(0);
    expect(parts[3].tokens).toBe(45);
  });

  it('says nothing before there is a reading', () => {
    expect(contextParts(null, [])).toEqual([]);
  });
});

describe('cacheShare', () => {
  const a = (cached: number | null, input: number | null) => ({ kind: 'assistant', usage: { input, cached } });
  it('is null before the first reply has a reading', () => {
    expect(cacheShare([])).toBeNull();
    expect(cacheShare([{ kind: 'user' }, a(null, null)])).toBeNull();
  });
  it('averages cached over input across the assistant turns, not just the last', () => {
    expect(cacheShare([a(0, 10000), a(9000, 10000)])).toEqual({ cached: 9000, input: 20000 });
  });
  it('skips turns without a reading and non-assistant blocks', () => {
    expect(cacheShare([{ kind: 'user', usage: { input: 5, cached: 5 } } as never, a(null, 100), a(8000, 10000)])).toEqual({
      cached: 8000,
      input: 10000,
    });
  });
});

describe('cacheTotals', () => {
  const a = (seq: number, input: number, cached: number, output = 0, ms = 0) => ({
    seq,
    kind: 'assistant',
    ms,
    usage: { input, cached, output },
  });
  it('sums sent, cached, generated and time across the turns', () => {
    expect(cacheTotals([a(1, 10000, 0, 100, 500), a(2, 12000, 11000, 200, 700)])).toEqual({
      input: 22000,
      cached: 11000,
      output: 300,
      ms: 1200,
      turns: 2,
      cold: 0,
    });
  });
  it('counts a cold read after the first, but not the natural cold start', () => {
    const t = cacheTotals([a(1, 10000, 0), a(2, 12000, 11000), a(3, 13000, 1000)]);
    expect(t.turns).toBe(3);
    expect(t.cold).toBe(1);
  });
  it('is empty before any reading', () => {
    expect(cacheTotals([{ seq: 1, kind: 'user' } as never])).toEqual({
      input: 0,
      cached: 0,
      output: 0,
      ms: 0,
      turns: 0,
      cold: 0,
    });
  });
});

describe('CacheBreakdown', () => {
  const blocks = [
    { seq: 1, kind: 'assistant', ms: 1000, usage: { input: 10000, cached: 0, output: 100 } },
    { seq: 2, kind: 'assistant', ms: 2000, usage: { input: 12000, cached: 11000, output: 200 } },
  ];
  it('shows the thread totals and a column per call', () => {
    const { container } = render(<CacheBreakdown blocks={blocks as never} />);
    expect(screen.getByText('50% reused')).toBeInTheDocument();
    expect(screen.getByText('Sent')).toBeInTheDocument();
    expect(screen.getByText('Generated')).toBeInTheDocument();
    expect(screen.getByText('Time')).toBeInTheDocument();
    expect(container.querySelectorAll('.cache-col')).toHaveLength(2);
  });
  it('says so before any call reported', () => {
    render(<CacheBreakdown blocks={[]} />);
    expect(screen.getByText(/No model call/)).toBeInTheDocument();
  });
});

describe('StatusLine', () => {
  it('offers a thread with no server to follow a way out, and no other value', () => {
    render(
      <StatusLine model={{ kind: 'none' }} providers={[]} choice={null} onPick={() => {}} report={null} thread="t1" running={false} />,
    );
    expect(screen.getByText(/no model — choose one/)).toBeInTheDocument();
    expect(document.querySelector('.statusline')!.children).toHaveLength(1);
  });

  it('puts the delivery control apart from the values that only report', () => {
    const { container } = render(
      <StatusLine
        model={{ kind: 'ok', name: 'local' }}
        providers={[{ name: 'local', model: 'm', key_hint: 'ab' } as never]}
        choice="local"
        onPick={() => {}}
        report={null}
        thread="t1"
        running
        delivery={{
          value: 'queue',
          set: () => {},
          options: [
            ['queue', 'Queue', 'At the next step'],
            ['interrupt', 'Interrupt', 'Stops the running turn'],
          ],
          icons: {} as never,
        }}
      />,
    );
    const kids = [...container.querySelector('.statusline')!.children];
    expect(kids).toHaveLength(2);
    // The last one is the one that acts, so the line pushes it to the far side.
    expect(kids[1].className).toContain('menu');
  });
});
