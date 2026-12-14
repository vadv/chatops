// What the timeline says between its events (ui-redesign §8.1): the day turning over, a
// stretch where nothing happened, and the time that need not be said twice. All of it decided
// from the stamps alone, so the same log read twice says the same thing.

import type { Block } from './types';

/** Ten minutes: shorter and every thought between two tool calls would be a pause. */
export const SILENCE_MS = 10 * 60_000;

/** The UTC calendar day of an RFC 3339 stamp, as the number of days since the epoch. */
export function dayOf(ts: string): number {
  return Math.floor(Date.parse(ts) / 86_400_000);
}

/**
 * The day divider's name: Today, Yesterday, or 2 Dec. The date is pinned to en-GB and its own
 * order — the interface is English, and a locale that writes `Dec 2` would put the day of the
 * month last, which is not what a divider is for.
 */
export function dayLabel(ts: string, now = Date.now()): string {
  const day = dayOf(ts);
  const today = dayOf(new Date(now).toISOString());
  if (day === today) return 'Today';
  if (day === today - 1) return 'Yesterday';
  return new Date(day * 86_400_000).toLocaleDateString('en-GB', { day: 'numeric', month: 'short' });
}

/**
 * How long nothing happened between two events, or null when the gap is not worth a line.
 * A stamp that will not parse is skipped rather than reported as a year of silence.
 */
export function silence(from: string, to: string): number | null {
  const gap = Date.parse(to) - Date.parse(from);
  if (!Number.isFinite(gap) || gap < SILENCE_MS) return null;
  return gap;
}

/** A finished gap in words: 12 min, 1 h 12 min, 2 d 4 h. */
export function quietFor(ms: number): string {
  const minutes = Math.round(ms / 60_000);
  if (minutes < 60) return `${minutes} min`;
  const hours = Math.floor(minutes / 60);
  if (hours < 24) return `${hours} h ${minutes - hours * 60} min`;
  return `${Math.floor(hours / 24)} d ${hours % 24} h`;
}

/** Whether two events share a minute: 07:45:58 and 07:45:02 are one moment to a reader. */
function sameMinute(a: string, b: string): boolean {
  return a.length >= 16 && b.length >= 16 && a.slice(0, 16) === b.slice(0, 16);
}

/** One decision per boundary: what the reader is told, or nothing. */
export type Between = { kind: 'day'; label: string } | { kind: 'silence'; text: string } | null;

/**
 * What goes between two events. The day divider wins when both apply: a gap that crosses
 * midnight is already told by the date, and two rules for one gap is noise. Nothing goes above
 * the first event — there is no earlier day for it to contrast with.
 */
export function between(prev: Block | undefined, next: Block, now = Date.now()): Between {
  if (!prev) return null;
  if (dayOf(prev.ts) !== dayOf(next.ts)) return { kind: 'day', label: dayLabel(next.ts, now) };
  const gap = silence(prev.ts, next.ts);
  return gap === null ? null : { kind: 'silence', text: `${quietFor(gap)} of nothing` };
}

/**
 * The events whose time is worth printing: the first, and each whose minute differs from the
 * one before. Repeating `07:45` four times over one minute of activity says nothing four times.
 * A `tool` block never prints a row of its own — it is answered inside the card of the call —
 * so it neither takes the minute nor shows it: without this the first visible row of a log that
 * opens mid-turn would have no time at all.
 */
export function timesToPrint(blocks: Block[]): Set<number> {
  const keep = new Set<number>();
  let last = '';
  for (const b of blocks) {
    if (b.kind === 'tool') continue;
    if (!last || !sameMinute(last, b.ts)) {
      keep.add(b.seq);
      last = b.ts;
    }
  }
  return keep;
}

/**
 * Runs of calls with nothing said between them (§8.6). Six calls in a row are one thing the
 * operator reads once; the runs are the indexes of the parts, because the parts are what the
 * card is drawn from and the adjacency is what the grouping turns on.
 */
export function callRuns(parts: ReadonlyArray<{ t: string }>): number[][] {
  const runs: number[][] = [];
  for (const [i, part] of parts.entries()) {
    if (part.t !== 'tool') continue;
    const last = runs[runs.length - 1];
    if (last && last[last.length - 1] === i - 1) last.push(i);
    else runs.push([i]);
  }
  return runs;
}

/**
 * What to do with each block of a finished turn (§8.7). Its intermediate steps become one row of
 * their own — a turn of four steps and seven calls is one thing the operator reads once, and the
 * answer is the part they came for. `fold` names the block the summary is drawn at; `undefined`
 * means draw this block as it is.
 *
 * A turn is left alone when it is the one in play (`openFrom`, the seq of the message that
 * started it) or when a call in it failed: the reader is then looking for what went wrong, and a
 * folded step is exactly where it hides.
 */
export function foldTurns(blocks: Block[], openFrom = Number.POSITIVE_INFINITY): Array<{ fold?: number; into?: number[] }> {
  const out = blocks.map(() => ({}));
  // Every block of the turn being gathered — the steps are the assistant ones, but a failed call
  // is a `tool` block of its own, and it is what decides whether the turn may fold.
  let turn: number[] = [];

  const close = () => {
    if (turn.length === 0) return;
    const steps = turn.filter((i) => blocks[i].kind === 'assistant');
    const live = turn.some((i) => blocks[i].seq >= openFrom);
    const broke = turn.some((i) => blocks[i].kind === 'tool' && blocks[i].ok === false);
    const folded = steps.slice(0, -1);
    // Two folded steps at the least: one would leave a summary saying `1 step · 1 call` above the
    // answer, which is less than the card it replaced. A single folded step folds only when it
    // carried a call and finished, and the answer has text of its own to speak over it; a plain,
    // failed, active, or unfinished step never folds alone.
    const solo = folded.length === 1 ? blocks[folded[0]] : undefined;
    const answer = steps.length > 0 ? blocks[steps[steps.length - 1]] : undefined;
    const oneFold =
      solo !== undefined &&
      solo.kind === 'assistant' &&
      solo.complete &&
      solo.parts.some((p) => p.t === 'tool') &&
      answer !== undefined &&
      answer.kind === 'assistant' &&
      answer.parts.some((p) => p.t === 'text' && p.text.trim() !== '');
    if (!live && !broke && (folded.length > 1 || oneFold)) {
      out[folded[0]] = { fold: folded[0], into: folded };
      for (const i of folded.slice(1)) out[i] = { fold: folded[0] };
    }
    turn = [];
  };

  for (const [i, block] of blocks.entries()) {
    if (block.kind === 'assistant' || block.kind === 'tool') turn.push(i);
    else close();
  }
  close();
  return out;
}

/**
 * What an error notice says to a person (§8.8). The service writes what the model server sent,
 * and that is the right thing in the log and the wrong thing on the screen: `401` with the words
 * for it is a decision, a JSON body is evidence. `raw` keeps the evidence behind a disclosure.
 */
export type Notice = { headline: string; detail: string; raw: boolean };

const STATUS: Array<[RegExp, string]> = [
  [/\b401\b|unauthorized|invalid api key|missing or invalid api key/i, 'The model server refused the key'],
  [/\b403\b|forbidden|not allowed/i, 'The model server refused this account'],
  [/\b404\b|no such model|not found/i, 'The model is not on that server'],
  [/\b429\b|rate limit|too many requests/i, 'The model server is rate limiting us'],
  [/\b5\d{2}\b|server error|bad gateway|unavailable/i, 'The model server failed'],
  [/timed? ?out|deadline|did not answer in time/i, 'The model server did not answer in time'],
  [/connect|dns|econnrefused|refused to connect|network/i, 'The model server could not be reached'],
];

export function readNotice(block: Extract<Block, { kind: 'system' }>): Notice {
  const text = block.text.trim();
  if (block.code && block.code !== 'error') return { headline: text, detail: '', raw: false };

  // `401` and the server's own words, whichever order the service put them in.
  const status = /\b(4\d{2}|5\d{2})\b/.exec(text)?.[1] ?? '';
  for (const [pattern, headline] of STATUS)
    if (pattern.test(text)) return { headline: withStatus(headline, status), detail: text, raw: true };
  if (/model request failed|failed: /i.test(text))
    return { headline: withStatus('The model call failed', status), detail: text, raw: true };
  return { headline: text, detail: '', raw: false };
}

const withStatus = (headline: string, status: string): string => (status ? `${headline} · ${status}` : headline);

/**
 * The same failure several times in a row is one notice with a count (§8.8): a provider that is
 * down says so once per attempt, and six identical rows say nothing at all.
 */
export function runsOfNotices(blocks: Block[]): Array<{ first: number; count: number; last: number }> {
  const out: Array<{ first: number; count: number; last: number }> = [];
  for (const [i, block] of blocks.entries()) {
    if (block.kind !== 'system' || block.code !== 'error') continue;
    const headline = readNotice(block).headline;
    const last = out[out.length - 1];
    const before = last ? blocks[last.last] : undefined;
    // The same failure again is one notice with a count and the stretch it covered (§8.8). The
    // operator's own messages in between are not a reason to break the run: they are drawn as
    // their own rows, and a retry is exactly what the interval says happened. A different day is
    // a different outage, and folding across it would print an interval that lies.
    if (before?.kind === 'system' && readNotice(before).headline === headline && before.ts.slice(0, 10) === block.ts.slice(0, 10)) {
      last.count += 1;
      last.last = i;
      continue;
    }
    out.push({ first: i, count: 1, last: i });
  }
  return out;
}
