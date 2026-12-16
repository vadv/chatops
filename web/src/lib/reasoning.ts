import type { Block } from './types';

export const reasoningOptions = [0, 1, 2, 3, 5, 'all'] as const;
export type ReasoningLimit = (typeof reasoningOptions)[number];

// The old preference was a boolean. Keep explicit opt-outs on upgrade.
export function reasoningLimit(value: unknown): ReasoningLimit {
  if (value === false) return 0;
  return reasoningOptions.find((n) => n === value) ?? 3;
}

export function reasoningLabel(n: ReasoningLimit): string {
  return n === 0 ? 'Off' : n === 'all' ? 'All' : String(n);
}

/** Count parts, not steps. A call, a message or an empty part cannot evict a thought. */
export function reasoningWindow(blocks: Block[], limit: ReasoningLimit, running: boolean, failed: boolean) {
  const thoughts = new Map<number, Set<number>>();
  const last = blocks.at(-1);
  const stopped = last?.kind === 'system' && ['stopped', 'cut', 'interrupted', 'error'].includes(last.code ?? '');
  if (!running && !failed && !stopped) return { openFrom: Infinity, thoughts };

  const start = blocks.findLastIndex((b) => b.kind === 'user');
  let left = limit === 'all' ? Infinity : limit;
  for (let i = blocks.length - 1; i > start && left > 0; i--) {
    const block = blocks[i];
    if (block.kind !== 'assistant') continue;
    const indexes = new Set<number>();
    for (let j = block.parts.length - 1; j >= 0 && left > 0; j--) {
      const part = block.parts[j];
      if (part.t !== 'thinking' || !part.text.trim()) continue;
      indexes.add(j);
      left--;
    }
    if (indexes.size > 0) thoughts.set(block.seq, indexes);
  }
  return { openFrom: blocks[start]?.seq ?? 0, thoughts };
}
