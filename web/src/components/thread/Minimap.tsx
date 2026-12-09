// The minimap (§14, §8.9): one mark per turn at the right edge of the timeline, coloured by how the
// turn ended. In a long thread it says where the trouble was without scrolling to find out.

import { useMemo } from 'react';
import { cx } from '../../lib/cx';
import { timeOfDay } from '../../lib/format';
import type { Block, UserBlock } from '../../lib/types';

/** What one mark says: the minute, and enough of the turn to recognise it. */
type Mark = { seq: number; kind: 'bad' | 'running' | 'wait' | 'plain'; tip: string };

const snippet = (b: UserBlock) => {
  const one = b.text.replace(/\s+/g, ' ').trim();
  return one.length > 90 ? `${one.slice(0, 90)}…` : one;
};

/** One mark per turn, and a turn starts where a person spoke.
 *
 *  What happened after is the colour: a `system` block with a code is a failure (§8.2's 401s are
 *  exactly that), an unfinished assistant is a turn in play, an unfinished user message is waiting
 *  on a send. Everything else is grey — which is the answer most turns deserve, and the only colour
 *  that carries no alarm. */
export function marksOf(blocks: Block[]): Mark[] {
  const out: Mark[] = [];
  for (let i = 0; i < blocks.length; i += 1) {
    const b = blocks[i];
    if (b.kind !== 'user') continue;
    let kind: Mark['kind'] = b.complete ? 'plain' : 'wait';
    for (let j = i + 1; j < blocks.length && blocks[j].kind !== 'user'; j += 1) {
      const after = blocks[j];
      if (after.kind === 'system' && after.code !== undefined) kind = 'bad';
      else if (after.kind === 'assistant' && !after.complete) kind = 'running';
    }
    out.push({ seq: b.seq, kind, tip: `${timeOfDay(b.ts)} · ${snippet(b)}` });
  }
  return out;
}

export function Minimap({ blocks, onJump }: { blocks: Block[]; onJump: (seq: number) => void }) {
  const marks = useMemo(() => marksOf(blocks), [blocks]);
  // Under eight turns the thread fits on one screen and a 6px column is 6px of content gone.
  // `shortcut:` a count stands in for the real trigger — "taller than the viewport" — which needs
  // a measurement this component does not have; switch when a thread of eight turns is scrollable.
  if (marks.length < 8) return null;

  return (
    <div className="minimap" aria-hidden>
      {marks.map((m, i) => (
        <button
          key={m.seq}
          type="button"
          // Evenly spread: the map is where in the thread a turn was, not how tall it was.
          style={{ top: `${(i / Math.max(1, marks.length - 1)) * 100}%` }}
          className={cx('minimap-mark', m.kind)}
          data-tip={m.tip}
          aria-label={`Jump to ${m.tip}`}
          tabIndex={-1}
          onClick={() => onJump(m.seq)}
        />
      ))}
    </div>
  );
}
