import { expect, it } from 'vitest';
import { reasoningLimit, reasoningWindow } from './reasoning';
import type { Block, ThinkingPart } from './types';

const ts = '2026-12-16T05:00:00Z';
const thought = (text: string): ThinkingPart => ({ t: 'thinking', text });
const blocks: Block[] = [
  { kind: 'assistant', seq: 1, ts, complete: true, parts: [thought('Earlier turn')] },
  { kind: 'user', seq: 2, ts, complete: true, text: 'Check' },
  { kind: 'assistant', seq: 3, ts, complete: true, parts: [thought('A'), { t: 'text', text: 'Checking' }, thought('B')] },
  { kind: 'assistant', seq: 4, ts, complete: true, parts: [thought('C'), thought('   ')] },
];

it('counts non-empty parts and stops at the user, including on a fresh snapshot', () => {
  expect(reasoningWindow(blocks, 0, true, false).thoughts.size).toBe(0);
  expect(reasoningWindow(blocks, 1, true, false).thoughts).toEqual(new Map([[4, new Set([0])]]));
  expect(reasoningWindow(blocks, 2, true, false).thoughts.get(3)).toEqual(new Set([2]));
  const all = reasoningWindow(blocks, 'all', true, false);
  expect(all.thoughts.get(3)).toEqual(new Set([0, 2]));
  expect(all.thoughts.has(1)).toBe(false);
  expect(all.openFrom).toBe(2);
  expect(reasoningWindow(blocks.slice(2), 5, true, false).thoughts).toEqual(all.thoughts);
});

it('keeps diagnostic tails after a stop or failure, but not a successful turn', () => {
  const live = reasoningWindow(blocks, 3, true, false);
  expect(reasoningWindow(blocks, 3, false, true)).toEqual(live);
  for (const code of ['stopped', 'interrupted', 'cut', 'error']) {
    expect(reasoningWindow([...blocks, { kind: 'system', seq: 5, ts, code, text: 'notice', complete: true }], 3, false, false)).toEqual(
      live,
    );
  }
  expect(reasoningWindow(blocks, 3, false, false)).toEqual({ openFrom: Infinity, thoughts: new Map() });
});

it('respects legacy opt-outs and validates stored preferences', () => {
  expect([false, true, null, 7, 'all', 5, 0].map((value) => reasoningLimit(value))).toEqual([0, 3, 3, 3, 'all', 5, 0]);
});
