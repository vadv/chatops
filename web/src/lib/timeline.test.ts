// The dividers of the timeline (§8.1): the day turning over, a stretch of nothing, and the
// times that need not be printed twice.
import { describe, expect, it } from 'vitest';
import { between, callRuns, dayLabel, foldTurns, quietFor, readNotice, runsOfNotices, silence, timesToPrint } from './timeline';
import type { Block } from './types';

/** NOW is fixed so the day names do not depend on when the suite runs. */
const NOW = Date.parse('2026-12-04T18:00:00.000Z');
const NOW_ISO = '2026-12-04T09:00:00.000Z';
const at = (iso: string): Block => ({ seq: 1, kind: 'user', ts: iso, text: '', complete: true }) as Block;

describe('dayLabel', () => {
  it('names today and yesterday by name and older days by date', () => {
    expect(dayLabel('2026-12-04T09:00:00.000Z', NOW)).toBe('Today');
    expect(dayLabel('2026-12-03T23:59:00.000Z', NOW)).toBe('Yesterday');
    expect(dayLabel('2026-12-02T09:00:00.000Z', NOW)).toBe('2 Dec');
  });
});

describe('silence', () => {
  it('is nothing under ten minutes and the gap over it', () => {
    expect(silence('2026-12-04T09:00:00.000Z', '2026-12-04T09:09:59.000Z')).toBeNull();
    expect(silence('2026-12-04T09:00:00.000Z', '2026-12-04T09:10:00.000Z')).toBe(600_000);
  });

  it('says nothing about a stamp it cannot read, rather than a year of silence', () => {
    expect(silence('not a stamp', '2026-12-04T09:00:00.000Z')).toBeNull();
  });
});

describe('quietFor', () => {
  it('reads in the largest unit that still fits', () => {
    expect(quietFor(12 * 60_000)).toBe('12 min');
    expect(quietFor(72 * 60_000)).toBe('1 h 12 min');
    expect(quietFor(52 * 3_600_000)).toBe('2 d 4 h');
  });
});

describe('between', () => {
  it('puts nothing above the first event', () => {
    expect(between(undefined, at('2026-12-02T09:00:00.000Z'))).toBeNull();
  });

  it('says which day the next event is on', () => {
    expect(between(at('2026-12-03T23:00:00.000Z'), at('2026-12-04T09:00:00.000Z'), NOW)).toEqual({ kind: 'day', label: 'Today' });
  });

  it('says how long nothing happened, and the day wins when both apply', () => {
    // Two days apart is a day change first; the silence would be redundant beside the date.
    expect(between(at('2026-12-02T09:00:00.000Z'), at('2026-12-04T09:00:00.000Z'), NOW)).toEqual({ kind: 'day', label: 'Today' });
    // The same day, a long gap: that is the pause worth naming.
    expect(between(at('2026-12-04T09:00:00.000Z'), at('2026-12-04T10:12:00.000Z'))).toEqual({
      kind: 'silence',
      text: '1 h 12 min of nothing',
    });
  });

  it('says nothing between two events a minute apart', () => {
    expect(between(at('2026-12-04T09:00:00.000Z'), at('2026-12-04T09:01:00.000Z'))).toBeNull();
  });
});

describe('timesToPrint', () => {
  it('prints the minute once, however many events share it', () => {
    const blocks = [
      { seq: 1, ts: '2026-12-04T09:00:10.000Z' },
      { seq: 2, ts: '2026-12-04T09:00:58.000Z' },
      { seq: 3, ts: '2026-12-04T09:01:02.000Z' },
    ] as Block[];
    expect([...timesToPrint(blocks)]).toEqual([1, 3]);
  });

  it('lets a minute go by a block that prints no row of its own', () => {
    // A log that opens mid-turn starts on a tool result, which is answered inside its call card.
    const blocks = [
      { seq: 7, kind: 'tool', ts: '2026-12-04T09:00:03.000Z' },
      { seq: 8, kind: 'assistant', ts: '2026-12-04T09:00:05.000Z' },
      { seq: 9, kind: 'user', ts: '2026-12-04T09:01:00.000Z' },
    ] as Block[];
    expect([...timesToPrint(blocks)]).toEqual([8, 9]);
  });

  it('prints the first event whatever minute it shares with nothing', () => {
    expect([...timesToPrint([] as Block[])]).toEqual([]);
    expect([...timesToPrint([{ seq: 7, ts: '2026-12-04T09:00:00.000Z' } as Block])]).toEqual([7]);
  });
});
describe('callRuns', () => {
  const step = (kinds: string[]) => kinds.map((t) => ({ t }));

  it('leaves a single call alone', () => {
    expect(callRuns(step(['tool']))).toEqual([[0]]);
    expect(callRuns(step(['text', 'tool']))).toEqual([[1]]);
  });

  it('gathers the calls that follow one another', () => {
    expect(callRuns(step(['tool', 'tool', 'tool']))).toEqual([[0, 1, 2]]);
  });

  it('breaks the run at anything said between them', () => {
    // Six calls with one sentence in the middle are two things, not one.
    expect(callRuns(step(['tool', 'tool', 'text', 'tool']))).toEqual([[0, 1], [3]]);
    expect(callRuns(step(['tool', 'thinking', 'tool']))).toEqual([[0], [2]]);
  });

  it('says nothing about a step with no calls', () => {
    expect(callRuns(step(['thinking', 'text']))).toEqual([]);
    expect(callRuns([])).toEqual([]);
  });
});
describe('foldTurns', () => {
  const step = (seq: number, parts: string[]): Block =>
    ({
      seq,
      kind: 'assistant',
      ts: '2026-12-04T09:00:00.000Z',
      parts: parts.map((t, i) => (t === 'text' ? { t, id: `c${i}`, text: 'said' } : { t, id: `c${i}` })),
      complete: true,
    }) as Block;
  const result = (seq: number, call: string, ok = true): Block =>
    ({ seq, kind: 'tool', ts: '2026-12-04T09:00:01.000Z', call, name: 'n', ok, output: '', complete: true }) as Block;
  const say = (seq: number): Block => ({ seq, kind: 'user', ts: '2026-12-04T09:00:02.000Z', text: '' }) as Block;

  it('leaves a turn of one step alone', () => {
    // A summary saying `1 step · 1 call` above the answer is less than the card it replaced.
    const blocks = [say(1), step(2, ['text']), result(3, 'c0')];
    expect(foldTurns(blocks)).toEqual([{}, {}, {}]);
  });

  it('never folds messages, including a message mixed with reasoning and a call', () => {
    const blocks = [say(1), step(2, ['thinking', 'text', 'tool']), result(3, 'c2'), step(4, ['text']), step(5, ['text'])];
    expect(foldTurns(blocks)).toEqual(blocks.map(() => ({})));
    expect(foldTurns([say(1), step(2, ['text', 'tool']), result(3, 'c1'), step(4, ['text'])])).toEqual([{}, {}, {}, {}]);
    // The last step may contain nothing readable at all.
    expect(foldTurns([step(1, ['text']), step(2, ['tool']), step(3, [])])).toEqual([{}, {}, {}]);
  });

  it('keeps technical runs on their own sides of a message', () => {
    const blocks = [
      step(1, ['thinking', 'tool']),
      result(2, 'c1'),
      step(3, ['tool']),
      result(4, 'c0'),
      step(5, ['text', 'tool']),
      result(6, 'c1'),
      step(7, ['tool']),
      result(8, 'c0'),
      step(9, ['text']),
    ];
    const folds = foldTurns(blocks);
    expect(folds[0].into).toEqual([0, 2]);
    expect(folds[4]).toEqual({});
    expect(folds[6].into).toEqual([6]);
    expect(folds[8]).toEqual({});
  });

  it('folds one finished step that carried a call under an answer with text', () => {
    const blocks = [say(1), step(2, ['tool']), result(3, 'c0'), step(4, ['text'])];
    const folds = foldTurns(blocks);
    // The detour is one row that speaks for itself; the answer stays.
    expect(folds.map((f) => f.fold)).toEqual([undefined, 1, undefined, undefined]);
    expect(folds[1].into).toEqual([1]);

    // Alone, a step without a call does not fold, nor does an answer without text.
    expect(foldTurns([say(1), step(2, ['text']), step(4, ['text'])]).map((f) => f.fold)).toEqual([undefined, undefined, undefined]);
    expect(foldTurns([say(1), step(2, ['tool']), result(3, 'c0'), step(4, [])]).map((f) => f.fold)).toEqual([
      undefined,
      undefined,
      undefined,
      undefined,
    ]);
  });

  it('leaves the turn in play unfolded', () => {
    const blocks = [say(1), step(2, ['tool']), step(4, ['text'])];
    expect(foldTurns(blocks, 1).map((f) => f.fold)).toEqual([undefined, undefined, undefined]);
  });

  it('leaves a turn with a failed call unfolded, and says why', () => {
    // The reader is looking for what went wrong, and a folded step is where it hides.
    const blocks = [say(1), step(2, ['tool']), result(3, 'c0', false), step(4, ['text']), step(6, ['text'])];
    expect(foldTurns(blocks).map((f) => f.fold)).toEqual([undefined, undefined, undefined, undefined, undefined]);
  });

  it('starts a new turn at anything that is not a step or its result', () => {
    const blocks = [
      step(1, ['thinking']),
      step(3, ['tool']),
      step(5, ['text']),
      say(7),
      step(8, ['tool']),
      step(10, ['thinking']),
      step(12, ['text']),
    ];
    const folds = foldTurns(blocks);
    // Two turns of three steps: each folds its first two, keeps its answer.
    expect(folds.map((f) => f.fold)).toEqual([0, 0, undefined, undefined, 4, 4, undefined]);
  });
});

describe('readNotice', () => {
  type Sys = Extract<Block, { kind: 'system' }>;
  const notice = (text: string, code = 'error'): Sys => ({ seq: 1, kind: 'system', ts: NOW_ISO, text, code, complete: true }) as Sys;

  it('says what the operator can act on, and keeps the server’s words behind it', () => {
    const n = readNotice(
      notice('Model request failed: model server answered 401 Unauthorized: {"error":{"message":"missing or invalid API key"}}'),
    );
    expect(n.headline).toBe('The model server refused the key · 401');
    expect(n.detail).toContain('missing or invalid API key');
    expect(n.raw).toBe(true);
  });

  it('tells the four ways a model server can fail apart', () => {
    expect(readNotice(notice('model server answered 429 Too Many Requests')).headline).toBe('The model server is rate limiting us · 429');
    expect(readNotice(notice('model server answered 503 Service Unavailable')).headline).toBe('The model server failed · 503');
    expect(readNotice(notice('connect error: connection refused')).headline).toBe('The model server could not be reached');
    expect(readNotice(notice('the engine did not answer in time')).headline).toBe('The model server did not answer in time');
  });

  it('leaves a notice that is not a failure as it was written', () => {
    // A compaction is news, not a problem: rewording it would say less than the service did.
    expect(readNotice(notice('Folded 40 blocks into the digest.', 'compaction'))).toEqual({
      headline: 'Folded 40 blocks into the digest.',
      detail: '',
      raw: false,
    });
  });

  it('still says something for a failure it has no word for', () => {
    const n = readNotice(notice('something nobody has seen before'));
    expect(n.headline).toBe('something nobody has seen before');
    expect(n.raw).toBe(false);
  });
});

describe('runsOfNotices', () => {
  const bad = (seq: number, text: string): Block =>
    ({ seq, kind: 'system', ts: '2026-12-04T09:00:00.000Z', text, code: 'error', complete: true }) as Block;
  const say = (seq: number): Block => ({ seq, kind: 'user', ts: '2026-12-04T09:00:00.000Z', text: '' }) as Block;
  const REFUSED = 'model server answered 401 Unauthorized';

  it('counts the same failure twice', () => {
    expect(runsOfNotices([bad(1, REFUSED), bad(2, REFUSED)])).toEqual([{ first: 0, count: 2, last: 1 }]);
  });

  it('folds across a retry, because the interval is the news', () => {
    // The operator's own messages stay as their own rows; folding the notice only takes the
    // duplicate. §8.8's own example is two refusals a minute apart, each after a retry.
    expect(runsOfNotices([bad(1, REFUSED), say(2), bad(3, REFUSED)])).toEqual([{ first: 0, count: 2, last: 2 }]);
  });

  it('does not fold across midnight', () => {
    // Two outages on two days are two outages, and one row would print an interval that lies.
    const late = { seq: 2, kind: 'system', ts: '2026-12-05T09:00:00.000Z', text: REFUSED, code: 'error', complete: true } as Block;
    expect(runsOfNotices([bad(1, REFUSED), late])).toHaveLength(2);
  });

  it('starts a new run at a different failure', () => {
    expect(runsOfNotices([bad(1, REFUSED), bad(2, 'model server answered 503')])).toHaveLength(2);
  });

  it('says nothing about a log with no failures', () => {
    const folded = { seq: 2, kind: 'system', ts: '2026-12-04T09:00:00.000Z', text: 'Folded.', code: 'compaction', complete: true } as Block;
    expect(runsOfNotices([say(1), folded])).toEqual([]);
  });
});
