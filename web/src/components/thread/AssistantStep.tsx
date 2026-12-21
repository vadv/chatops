// One model call: its reasoning, its text, the tools it called, and what they returned.

import { Ban, Check, ChevronDown, Wrench, X } from 'lucide-react';
import { memo, useCallback, useRef, useState } from 'react';
import { Spinner } from '../ui';
import { cx } from '../../lib/cx';
import { compact, duration } from '../../lib/format';
import { callRuns } from '../../lib/timeline';
import type { AssistantBlock, ToolBlock } from '../../lib/types';
import { Markdown } from '../Markdown';
import { AssistantAttachments, type AssistantAttachmentsHandle } from './AssistantAttachments';
import { MessageHead } from './MessageHead';
import { Thinking } from './Thinking';
import { ToolCard } from './ToolCard';

/** A part is still receiving text while it is the last part of an unfinished block. */
export function isLive(block: AssistantBlock, index: number): boolean {
  return !block.complete && index === block.parts.length - 1 && block.parts[index]?.ms == null;
}

/**
 * What a step cost (§8.4). The numbers are hidden until the reader asks: a step is its text, and
 * `21.4k→239 · cache 97%` on every step is a wall of figures nobody reads. What *is* always
 * visible is the two things that cost money or cut the answer short — those are news, not
 * metadata, and they read as a chip rather than as a number.
 */
function StepMeta({ block, prev }: { block: AssistantBlock; prev?: { input: number; cached: number } }) {
  const { input, output, cached } = block.usage ?? {};
  // The cache is healthy when it grows with the prompt. Red when it shrank (something
  // rewrote the prefix) or when the prompt grew and the cache did not (the server re-read
  // everything past the old prefix). Either way the operator paid for a full read.
  const dropped =
    cached != null &&
    input != null &&
    prev != null &&
    (cached < prev.cached || (input > prev.input && cached <= prev.cached && cached < input * 0.9));
  const cut = block.stop === 'length';

  const bits: string[] = [];
  if (block.ms !== undefined) bits.push(duration(block.ms));
  if (input != null || output != null) bits.push(`${compact(input ?? 0)}→${compact(output ?? 0)} tok`);
  // The share of the prompt the server served from its prefix cache, not the token count: a
  // percentage says how well the cache is working, `17900 cached` makes the reader do it.
  if (cached != null && input) bits.push(`cache ${Math.round((cached / input) * 100)}%`);

  if (bits.length === 0 && !dropped && !cut) return null;
  return (
    <div className="step-meta">
      {dropped && <span className="chip bad">cache lost</span>}
      {cut && <span className="chip warn">cut by length</span>}
      {bits.length > 0 && (
        <span className="step-meta-hint">
          {bits.map((bit) => (
            <span key={bit}>{bit}</span>
          ))}
        </span>
      )}
    </div>
  );
}

/**
 * Calls in a row with nothing said between them are one line (§8.6): how many, of what, and how
 * the run ended. A run with a failure in it opens itself, because the failed call is the news and
 * a green `6/6` next to it would be the only thing on the screen.
 */
function CallRun({
  parts,
  indexes,
  results,
  chat,
  turnRunning,
  streaming,
  liveOutput,
  waitingCall,
}: {
  parts: AssistantBlock['parts'];
  indexes: number[];
  results: Map<string, ToolBlock>;
  chat?: string;
  turnRunning?: boolean;
  streaming: boolean;
  liveOutput: Record<number, string>;
  waitingCall?: string;
}) {
  const [manual, setOpen] = useState<boolean>();
  const grouped = indexes.length > 1;
  let busy = false;
  const tally = new Map<string, number>();
  let answered = 0;
  let took = 0;
  let failed = false;
  for (const i of indexes) {
    const part = parts[i];
    if (part.t !== 'tool') continue;
    const name = part.name || 'calling…';
    tally.set(name, (tally.get(name) ?? 0) + 1);
    const r = results.get(part.id);
    if (turnRunning && (r ? !r.complete : streaming)) busy = true;
    if (r?.complete) {
      answered += 1;
      took += r.ms ?? 0;
      if (r.ok === false) failed = true;
    }
  }
  const open = !grouped || (manual ?? (busy || failed));

  const kinds = [...tally].map(([name, n]) => (n > 1 ? `${name} ×${n}` : name));
  return (
    <div className={grouped ? cx('tool', 'run', failed && 'fail', open && 'open') : undefined}>
      {grouped && (
        <button type="button" className="tool-head" onClick={() => setOpen(!open)} aria-expanded={open}>
          <span className="tool-icon">
            <Wrench size={13} />
          </span>
          <span className="tool-name">{indexes.length} calls</span>
          <span className="tool-hint ellipsis">{kinds.join(' · ')}</span>
          <span className="tool-state">
            {busy ? <Spinner size={11} /> : failed ? <X size={12} /> : answered < indexes.length ? <Ban size={12} /> : <Check size={12} />}
            <span className={failed ? 'bad' : undefined}>
              {answered}/{indexes.length}
            </span>
            {!busy && <span>{duration(took)}</span>}
          </span>
          <ChevronDown size={13} className={cx('chev', open && 'open')} />
        </button>
      )}
      {open && (
        <div className={grouped ? 'tool-body' : undefined}>
          {indexes.map((i) => {
            const part = parts[i];
            if (part.t !== 'tool') return null;
            const result = results.get(part.id);
            return (
              <ToolCard
                key={i}
                part={part}
                streaming={streaming}
                result={result}
                onInspect={() => setOpen(true)}
                chat={chat}
                liveText={result ? liveOutput[result.seq] : undefined}
                turnRunning={turnRunning}
                waiting={part.id === waitingCall}
              />
            );
          })}
        </div>
      )}
    </div>
  );
}

export const AssistantStep = memo(function AssistantStep({
  block,
  prev,
  results,
  showThinking,
  liveOutput,
  chat,
  thoughts,
  paused,
  onPin,
  turnRunning = false,
  waitingCall,
  active,
}: {
  block: AssistantBlock;
  /** The previous model call's counts, to flag a cache that did not grow with the prompt. */
  prev?: { input: number; cached: number };
  results: Map<string, ToolBlock>;
  showThinking: boolean;
  /** The chat of the thread: where a command can be taken to a shell. */
  chat?: string;
  /** Automatically expanded parts in this step; the user can override each. */
  thoughts?: ReadonlySet<number>;
  paused?: boolean;
  onPin?: (seq: number, index: number, full: boolean) => void;
  /** The turn is in play: its tool calls can still be running. */
  turnRunning?: boolean;
  /**
   * The block is the turn's current one: the last block, while the turn is still in play. A
   * stopped or failed turn leaves its assistant unfinished on the wire, and that unfinished
   * block must not read as live. Absent keeps the old "unfinished means live" behaviour.
   */
  active?: boolean;
  /** The call id of the question that is still open. */
  waitingCall?: string;
  /** Output running tools have pushed, by the seq of their block. */
  liveOutput: Record<number, string>;
}) {
  // Live means "still being written now", which needs both an unfinished block and the turn
  // still in play; an unfinished block of an over turn is finished news, not a live one.
  const live = (active ?? true) && !block.complete;
  // The runs are found once per step, not once per part.
  const runs = callRuns(block.parts);
  const text = block.parts
    .filter((p) => p.t === 'text')
    .map((p) => p.text)
    .join('\n\n');

  // Files the answer mentions, and the preview a clicked link opens: one handle, so a
  // link in the text and a card are the same door.
  const filesRef = useRef<AssistantAttachmentsHandle>(null);
  const openLocalFile = useCallback((path: string) => filesRef.current?.open(path), []);

  return (
    <div className={cx('step', live && 'live')}>
      {text.trim() && <MessageHead who="Assistant" text={text} live={live} />}
      {live && block.parts.length === 0 && <Thinking text="" live open={showThinking} />}
      {block.parts.map((part, i) => {
        if (part.t === 'thinking') {
          return (
            <Thinking
              key={i}
              text={part.text}
              ms={part.ms}
              live={live && isLive(block, i)}
              open={showThinking && !!thoughts?.has(i)}
              paused={paused}
              onPin={(full) => onPin?.(block.seq, i, full)}
            />
          );
        }
        // A local link is taken here even while the text streams: the click must not leave
        // the page, and there is simply nothing to open until the answer is finished.
        if (part.t === 'text') return <Markdown key={i} text={part.text} caret={live && isLive(block, i)} onLocalLink={openLocalFile} />;
        // Keep the same card mounted when a second streamed call makes it a group.
        const run = runs.find((r) => r[0] === i);
        if (!run) return null;
        return (
          <CallRun
            key={run[0]}
            parts={block.parts}
            indexes={run}
            results={results}
            chat={chat}
            turnRunning={turnRunning}
            streaming={live}
            liveOutput={liveOutput}
            waitingCall={waitingCall}
          />
        );
      })}
      {/* Files the finished answer mentions: cards under it, never while it streams. */}
      {!live && text.trim() && <AssistantAttachments ref={filesRef} chat={chat} text={text} />}

      {/* The step's own row: what it cost. The copy button lives in the head of the message. */}
      {!live && (
        <div className="step-foot">
          <StepMeta block={block} prev={prev} />
        </div>
      )}
    </div>
  );
});
