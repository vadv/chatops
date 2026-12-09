// The status line: what it says about the model when there is none, and how the four parts of
// the window are split. Both are the numbers an operator acts on, so both are pinned.
import { cleanup, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import { cacheHealth, contextParts, modelState, StatusLine } from './StatusLine';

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

describe('cacheHealth', () => {
  it('is lost when the cache did not grow with the prompt, and quiet before the first reply', () => {
    expect(cacheHealth(null)).toBeNull();
    expect(cacheHealth({ cached: 9000, input: 10000 })).toBe('ok');
    expect(cacheHealth({ cached: 8000, input: 10000 })).toBe('lost');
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
