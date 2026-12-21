// The rows of a thread's timeline: one line per event on the rail, the dividers between them,
// the notice of a failed run, and the summary a folded turn ends on. Moved out of ThreadView.tsx
// unchanged; the live/current-turn rule that colours a row lives with the timeline itself.

import { ChevronRight, Layers, RotateCcw, Square, TriangleAlert, Wrench, Zap, ZapOff } from 'lucide-react';
import { Fragment, useState, type ReactElement, type ReactNode } from 'react';
import { retryThread } from '../../lib/actions';
import { cx } from '../../lib/cx';
import { duration, fullStamp, plural, timeOfDay } from '../../lib/format';
import { navigate } from '../../lib/router';
import { type Between, readNotice } from '../../lib/timeline';
import { type AssistantBlock, type Block, type Job } from '../../lib/types';
import { Button } from '../ui';

const NOTICE_ICON: Record<string, ReactNode> = {
  error: <TriangleAlert size={11} />,
  compaction: <Layers size={11} />,
  stopped: <Square size={10} />,
  interrupted: <ZapOff size={11} />,
  // A turn cut short for a message is not the same truth as a restart cutting it.
  cut: <Zap size={11} />,
};

/**
 * One line of the timeline: a time, a dot on the rail, and what happened. The dot is 6px and
 * coloured by what the event is (§8.1) — a 24px icon in a circle took a third of the row to say
 * what a colour says at a glance, and it pushed the text away from the time.
 */
export function Row({
  seq,
  ts,
  kind,
  mark,
  time,
  live,
  children,
}: {
  /** The block this row stands for: the minimap jumps to it by this number. */
  seq: number;
  ts: string;
  kind: Block['kind'] | 'work' | 'injection';
  mark?: string;
  /** False when the minute is the same as the event above, and the time is the same news. */
  time?: boolean;
  live?: boolean;
  children: ReactNode;
}) {
  return (
    <li className={cx('tl-row', live && 'is-live')} data-kind={kind} data-seq={seq}>
      <span className="tl-time" data-tip={fullStamp(ts)}>
        {time === false ? '' : timeOfDay(ts)}
      </span>
      <span className={cx('tl-dot', mark)} />
      <div className="tl-body">{children}</div>
    </li>
  );
}

/** The job a message came from, when this browser still has its record. */
export function jobOf(jobs: Record<string, Job>, name: string | undefined): Job | undefined {
  if (!name) return undefined;
  return Object.values(jobs).find((j) => j.name === name || j.id === name);
}

/** What a divider says between two events, or nothing at all. */
export function Divider({ what }: { what: Between }) {
  if (!what) return null;
  return (
    <li className={cx('tl-gap', what.kind)} data-kind={what.kind}>
      <span className="tl-time" />
      <span className="tl-dot" />
      <div className="tl-body">
        <span>{what.kind === 'silence' ? `── ${what.text} ──` : what.label}</span>
      </div>
    </li>
  );
}

export type Layout = { block: Block; time: boolean; what: Between };

/** The blocks a fold took in, gathered at the row that stands in for them. */
export const stepsOf = (folds: Array<{ fold?: number; into?: number[] }>, layout: Layout[], from: number): Layout[] =>
  (folds[from].into ?? []).map((i) => layout[i]);

/** Token counts the way a summary reads them: `98k`, not `98,412`. */
export const thousands = (n: number): string => (n < 1000 ? String(n) : `${(n / 1000).toFixed(n < 100_000 ? 1 : 0)}k`);

/**
 * A notice of the run (§8.8). What the service wrote is what the model server sent; what the
 * operator acts on is the headline, and the server's own words are behind a disclosure. A refusal
 * has two things at hand: the provider, where the key is, and the turn again.
 */
export function Notice({
  block,
  run,
  span,
  time,
  id,
}: {
  block: Extract<Block, { kind: 'system' }>;
  run: { count: number };
  span: [string, string];
  time?: boolean;
  id: string;
}) {
  const [open, setOpen] = useState(false);
  const { headline, detail, raw } = readNotice(block);
  const from = timeOfDay(span[0]);
  const to = timeOfDay(span[1]);
  const same = span[0].slice(0, 16) === span[1].slice(0, 16);

  return (
    <Row seq={block.seq} ts={block.ts} kind="system" mark={block.code} time={time}>
      <div className={cx('notice', block.code)}>
        <div className="notice-head">
          {NOTICE_ICON[block.code ?? '']}
          <span className="notice-what">{headline}</span>
          {run.count > 1 && (
            <span className="notice-runs">
              ×{run.count} · {same ? from : `${from}–${to}`}
            </span>
          )}
        </div>
        {raw && (
          <div className="notice-actions">
            {/* The two ways out of a refusal, side by side: where the key is, and the turn again.
               Not `ghost`: a ghost button here reads as a sentence, not as a way out. */}
            <Button icon={<Wrench size={13} />} onClick={() => navigate('/admin/model')}>
              The provider
            </Button>
            <Button icon={<RotateCcw size={13} />} onClick={() => void retryThread(id)}>
              Try again
            </Button>
            {detail && (
              <button type="button" className="notice-more" onClick={() => setOpen(!open)} aria-expanded={open}>
                {open ? '▾' : '▸'} the server’s answer
              </button>
            )}
          </div>
        )}
        {open && detail && <pre className="notice-raw">{detail}</pre>}
      </div>
    </Row>
  );
}

/**
 * What a finished turn's steps add up to (§8.7): how many, how many calls they made, how long the
 * turn took, and what it cost. The steps themselves are one screenful of the same three shapes;
 * this row is the part an operator scans a long thread by.
 */
export function TurnSummary({
  steps,
  time,
  step,
}: {
  steps: Layout[];
  time?: boolean;
  /** Draws one folded step exactly as an unfolded one is drawn. */
  step: (block: Extract<Block, { kind: 'assistant' }>, key: number) => ReactElement;
}) {
  const [open, setOpen] = useState(false);
  let calls = 0;
  let took = 0;
  let input = 0;
  let output = 0;
  let counted = false;
  for (const { block } of steps) {
    if (block.kind !== 'assistant') continue;
    calls += block.parts.filter((p) => p.t === 'tool').length;
    took += block.ms ?? 0;
    if (block.usage) {
      input += block.usage.input ?? 0;
      output += block.usage.output ?? 0;
      counted = true;
    }
  }
  const bits = [
    plural(steps.length, 'step'),
    calls > 0 ? plural(calls, 'call') : '',
    took > 0 ? duration(took) : '',
    counted ? `${thousands(input)}→${thousands(output)} tok` : '',
  ].filter(Boolean);

  return (
    <>
      <Row seq={steps[0].block.seq} ts={steps[0].block.ts} kind="assistant" mark="tool" time={time}>
        <button type="button" className="turn-steps" onClick={() => setOpen(!open)} aria-expanded={open}>
          <ChevronRight size={12} className={cx('chev', open && 'open')} />
          <span>Activity · {bits.join(' · ')}</span>
        </button>
      </Row>
      {/* The steps as they were, each on its own row of the same rail: a summary is a record that
          something happened, and an operator who opens it is asking to see it. */}
      {open && steps.map(({ block }, i) => (block.kind === 'assistant' ? <Fragment key={block.seq}>{step(block, i)}</Fragment> : null))}
    </>
  );
}

/** The kind of an assistant step, which is what its dot is coloured by. */
export function stepMark(block: AssistantBlock): string {
  const first = block.parts[0];
  if (first?.t === 'thinking') return 'thinking';
  if (first?.t === 'tool') return 'tool';
  return '';
}
