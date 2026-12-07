// One model call: its reasoning, its text, the tools it called, and what they returned.

import { Copy } from 'lucide-react';
import { copyText } from '../../lib/clipboard';
import { memo } from 'react';
import { cx } from '../../lib/cx';
import { duration } from '../../lib/format';
import { toast } from '../../lib/toasts';
import type { AssistantBlock, ToolBlock } from '../../lib/types';
import { Markdown } from '../Markdown';
import { IconButton } from '../ui';
import { Thinking } from './Thinking';
import { ToolCard } from './ToolCard';

/** A part is still receiving text while it is the last part of an unfinished block. */
export function isLive(block: AssistantBlock, index: number): boolean {
  return !block.complete && index === block.parts.length - 1;
}

function StepMeta({ block, prevCached }: { block: AssistantBlock; prevCached?: number }) {
  const bits: string[] = [];
  if (block.stop && block.stop !== 'stop' && block.stop !== 'tool_calls') bits.push(block.stop);
  if (block.ms !== undefined) bits.push(duration(block.ms));
  const { input, output, cached } = block.usage ?? {};
  if (input != null || output != null) bits.push(`${input ?? '–'} → ${output ?? '–'} tok`);
  // How much of the input the server served from its prefix cache. A 0 next to a large input
  // means the whole prompt was re-read, which is exactly what the operator pays for.
  if (cached != null) bits.push(`${cached} cached`);
  if (!bits.length) return null;
  // A count lower than the previous call's means the cache shrank: something rewrote the
  // prefix or evicted it. Red, so it is the first thing the eye lands on.
  const dropped = cached != null && prevCached != null && cached < prevCached;
  return (
    <div className={cx('step-meta', dropped && 'cache-lost')}>
      {bits.map((bit) => (
        <span key={bit}>{bit}</span>
      ))}
    </div>
  );
}

export const AssistantStep = memo(function AssistantStep({
  block,
  prevCached,
  results,
  showThinking,
  liveOutput,
  chat,
  turnLive = false,
  turnRunning = false,
  waitingCall,
}: {
  block: AssistantBlock;
  /** Cached tokens of the previous model call, to flag a shrinking cache. */
  prevCached?: number;
  results: Map<string, ToolBlock>;
  showThinking: boolean;
  /** The chat of the thread: where a command can be taken to a shell. */
  chat?: string;
  /** The turn is still going: its reasoning stays open to be read. */
  turnLive?: boolean;
  /** The turn is in play: its tool calls can still be running. */
  turnRunning?: boolean;
  /** The call id of the question that is still open. */
  waitingCall?: string;
  /** Output running tools have pushed, by the seq of their block. */
  liveOutput: Record<number, string>;
}) {
  const live = !block.complete;
  const text = block.parts
    .filter((p) => p.t === 'text')
    .map((p) => p.text)
    .join('\n\n');

  return (
    <div className={cx('step', live && 'live')}>
      {live && block.parts.length === 0 && <Thinking text="" live turnLive open={showThinking} />}
      {block.parts.map((part, i) => {
        if (part.t === 'thinking') {
          return <Thinking key={i} text={part.text} ms={part.ms} live={isLive(block, i)} turnLive={turnLive} open={showThinking} />;
        }
        if (part.t === 'text') return <Markdown key={i} text={part.text} caret={isLive(block, i)} />;
        const result = results.get(part.id);
        return (
          <ToolCard
            key={part.id}
            part={part}
            streaming={live}
            result={result}
            chat={chat}
            liveText={result ? liveOutput[result.seq] : undefined}
            turnRunning={turnRunning}
            waiting={part.id === waitingCall}
          />
        );
      })}
      {!live && <StepMeta block={block} prevCached={prevCached} />}
      {!live && text.trim() && (
        <IconButton
          size="s"
          label="Copy message"
          icon={<Copy size={13} />}
          className="step-copy"
          onClick={() =>
            void copyText(text).then(
              () => toast('Copied', 'ok'),
              () => toast('Could not copy', 'error'),
            )
          }
        />
      )}
    </div>
  );
});
