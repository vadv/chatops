// §14: the minimap says where in a long thread the trouble was. What is checked here is the colour
// rule and the one-mark-per-turn rule — the part a screenshot cannot vouch for.

import { cleanup, render } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import type { Block, UserBlock } from '../../lib/types';
import { Minimap, marksOf } from './Minimap';

const said = (seq: number, text: string, over: Partial<UserBlock> = {}): UserBlock => ({
  seq,
  kind: 'user',
  ts: `2026-12-09T08:${String(seq).padStart(2, '0')}:00Z`,
  text,
  complete: true,
  ...over,
});

const answered = (seq: number, over: Partial<Block> = {}): Block =>
  ({ seq, kind: 'assistant', ts: '2026-12-09T08:01:00Z', complete: true, parts: [], ...over }) as Block;

const failed = (seq: number): Block =>
  ({ seq, kind: 'system', ts: '2026-12-09T08:02:00Z', text: 'unauthorised', code: '401', complete: true }) as Block;

afterEach(cleanup);

describe('the minimap', () => {
  it('gives one mark per turn, and no mark for what a tool answered', () => {
    const blocks: Block[] = [
      said(1, 'first'),
      answered(2),
      { seq: 3, kind: 'tool', ts: '', complete: true } as Block,
      said(4, 'second'),
      answered(5),
    ];
    expect(marksOf(blocks).map((m) => m.seq)).toEqual([1, 4]);
  });

  it('colours a turn by what happened in it', () => {
    const blocks: Block[] = [
      said(1, 'the one that failed'),
      failed(2),
      said(3, 'the one in play'),
      answered(4, { complete: false }),
      said(5, 'the ordinary one'),
      answered(6),
      said(7, 'the one still being typed', { complete: false }),
    ];
    const marks = marksOf(blocks);
    expect(marks.map((m) => m.kind)).toEqual(['bad', 'running', 'plain', 'wait']);
  });

  it('stays out of a short thread, where a 6px column only covers content', () => {
    const { unmount } = render(<Minimap blocks={[said(1, 'a'), said(2, 'b')]} onJump={() => {}} />);
    expect(document.querySelector('.minimap')).toBeNull();
    unmount();

    const many = Array.from({ length: 9 }, (_, i) => said(i + 1, `turn ${i + 1}`));
    render(<Minimap blocks={many} onJump={() => {}} />);
    expect(document.querySelectorAll('.minimap-mark').length).toBe(9);
  });

  it('says the minute and enough of the turn to recognise it', () => {
    const long = 'x'.repeat(200);
    const marks = marksOf([said(1, long)]);
    expect(marks[0].tip).toContain('08:01');
    // A 200-character message is not a tooltip; it is cut, and the cut is marked.
    expect(marks[0].tip.length).toBeLessThan(120);
    expect(marks[0].tip).toContain('…');
  });
});
