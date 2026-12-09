// What the thread costs and who it asks, on one 24px line under the composer (§7). Every
// segment is a value and opens the home of that value: the model opens its picker, the context
// and the cache open the breakdown, the agent opens the chat's settings.

import { AlertTriangle, ChevronDown } from 'lucide-react';
import type { ReactNode } from 'react';
import { compact } from '../../lib/format';
import { cx } from '../../lib/cx';
import { navigate } from '../../lib/router';
import { providerHealth } from '../../lib/signals';
import { useStoreState } from '../../lib/store';
import { useThread } from '../../lib/thread';
import type { ContextReport, Delivery, Provider } from '../../lib/types';
import { Menu } from '../ui';
import { ContextBreakdown } from './ContextInfo';

/** What the model segment is saying. `none` is the one that stops the operator from sending. */
export type ModelState = { kind: 'ok'; name: string } | { kind: 'bad'; name: string; why: string } | { kind: 'none' };

/**
 * What this thread's model looks like: the name, or what is wrong with it. An empty `provider` is
 * not a fault — it means the thread follows the service's default — so only a name no server now
 * carries, or no default to follow either, is the red one.
 */
export function modelState(provider: string | null | undefined, names: string[], defaultName: string): ModelState {
  const name = provider || defaultName;
  if (!name) return { kind: 'none' };
  if (provider && !names.includes(provider)) return { kind: 'bad', name, why: 'gone' };
  return { kind: 'ok', name };
}

/**
 * How full the window is, in the four parts the prompt is built from: the system prompt with the
 * tool definitions, the digest, the turns before the last one, and the last one. The report has
 * tokens per piece but none per block, so the split of the turns between log and tail is a share
 * of their total taken from the blocks — the total is the measured one, the split is an estimate.
 */
export function contextParts(report: ContextReport | null, blocks: { kind: string }[]): { label: string; tokens: number; tip: string }[] {
  if (!report) return [];
  const p = report.parts;
  const turns = (p.user ?? 0) + (p.assistant ?? 0) + (p.reasoning ?? 0) + (p.calls ?? 0) + (p.results ?? 0);
  const lastUser =
    blocks
      .map((b, i) => (b.kind === 'user' ? i : -1))
      .filter((i) => i >= 0)
      .pop() ?? -1;
  const share = blocks.length > 0 ? (blocks.length - lastUser) / blocks.length : 0;
  return [
    {
      label: 'system',
      tokens: (p.instructions ?? 0) + (p.tools ?? 0),
      tip: "the chat's prompt, the runtime notes and the tool definitions",
    },
    { label: 'digest', tokens: p.digest ?? 0, tip: 'the summary of the turns folded out of the window' },
    { label: 'log', tokens: Math.round(turns * (1 - share)), tip: 'the turns in the window, before the last one' },
    { label: 'tail', tokens: Math.round(turns * share), tip: 'the last turn' },
  ];
}

/** What the last model call was served from the prefix cache, or null before the first reply. */
function cacheShare(blocks: { kind: string; usage?: { input: number | null; cached?: number | null } }[]) {
  for (let i = blocks.length - 1; i >= 0; i--) {
    const b = blocks[i];
    const { input, cached } = b.kind === 'assistant' ? (b.usage ?? {}) : {};
    if (cached != null && input != null && input > 0) return { cached, input };
  }
  return null;
}

/** How the cache is doing. The same rule `StepMeta` uses on the block it belongs to. */
export function cacheHealth(c: { cached: number; input: number } | null): 'ok' | 'lost' | null {
  if (!c) return null;
  return c.cached < c.input * 0.9 ? 'lost' : 'ok';
}

export function StatusLine({
  model,
  providers,
  choice,
  onPick,
  report,
  thread,
  agent,
  chat,
  delivery,
  running,
}: {
  model: ModelState;
  providers: Provider[];
  /** The name the picker shows as chosen, ahead of the service's answer to a change. */
  choice: string | null;
  onPick: (name: string | null) => void;
  report: ContextReport | null;
  thread: string;
  /** The chat's system prompt, by id; nothing is shown until it is set. */
  agent?: string;
  chat?: string;
  /** How this message enters. Shown only while a turn runs — before that there is no queue. */
  delivery?: {
    value: Delivery;
    set: (v: Delivery) => void;
    options: ReadonlyArray<readonly [Delivery, string, string]>;
    icons: Record<Delivery, ReactNode>;
  };
  running: boolean;
}) {
  const state = useStoreState();
  const blocks = useThread(thread).blocks;
  const health = providerHealth(Object.values(state.threads), model.kind === 'none' ? undefined : model.name);
  const parts = contextParts(report, blocks);
  const cache = cacheShare(blocks);
  const cacheIs = cacheHealth(cache);
  const share = report && report.window > 0 ? Math.min(1, report.estimated / report.window) : 0;
  // Past four fifths the window is the thing to watch; past 95% it has to be folded now.
  const level = share > 0.95 ? 'full' : share > 0.8 ? 'high' : 'ok';
  const agentTitle = state.prompts?.find((p) => p.id === agent)?.title;

  return (
    <div className="statusline">
      {model.kind === 'none' ? (
        <span className="sl-seg bad" data-tip="No server is set — this thread refuses until it has one">
          <AlertTriangle size={11} /> no model — choose one
        </span>
      ) : (
        <Menu
          label="The server this thread asks"
          drop="up"
          keepOpen
          panelClassName="setup-pop"
          summary={
            <span className={cx('sl-seg', health?.kind === 'refused' && 'bad')} data-tip="The server this thread asks">
              <span className="sl-dot" data-health={health?.kind ?? 'ok'} />
              {model.name}
              {health?.kind === 'refused' && <span className="sl-why"> · {health.code}</span>}
              <ChevronDown size={10} className="chev" />
            </span>
          }
        >
          <div className="menu-title">Model</div>
          <button type="button" className={cx('menu-item', !choice && 'current')} onClick={() => onPick(null)}>
            <span className="opt-title">Follow the service</span>
            <span className="opt-sub mono">{state.providers?.default || 'no default'}</span>
          </button>
          {providers.map((p) => (
            <button key={p.name} type="button" className={cx('menu-item', p.name === choice && 'current')} onClick={() => onPick(p.name)}>
              <span className="opt-title">{p.name}</span>
              <span className="opt-sub mono">
                {p.model}
                {p.key_hint ? ` · key ${p.key_hint}` : ' · no key'}
              </span>
            </button>
          ))}
        </Menu>
      )}

      {report && (
        <Menu
          label="What the next prompt costs"
          drop="up"
          keepOpen
          panelClassName="ctx-pop"
          summary={
            <span className={cx('sl-seg num', level !== 'ok' && 'bad')} data-tip="What the next prompt costs">
              ctx {compact(report.estimated)} / {compact(report.window)}
              <span className="sl-ctx" data-level={level}>
                {parts.map((p) => (
                  <span key={p.label} data-tip={`${p.label} ${compact(p.tokens)} — ${p.tip}`} style={{ flexGrow: p.tokens || 0.0001 }} />
                ))}
              </span>
              {level === 'full' && <span className="sl-why"> · fold it</span>}
            </span>
          }
        >
          <ContextBreakdown report={report} thread={thread} />
        </Menu>
      )}

      {cacheIs && (
        <span
          className={cx('sl-seg num', cacheIs === 'lost' && 'bad')}
          data-tip={
            cacheIs === 'lost'
              ? 'The prefix cache did not grow with the prompt — the last call re-read it'
              : 'How much of the last prompt the server served from its prefix cache'
          }
        >
          {cacheIs === 'lost' ? 'cache lost' : `cache ${Math.round((cache!.cached / cache!.input) * 100)}%`}
        </span>
      )}

      {agentTitle && chat && (
        <button type="button" className="sl-seg" data-tip="The chat's system prompt" onClick={() => navigate(`/c/${chat}?tab=settings`)}>
          agent {agentTitle}
        </button>
      )}

      {running && delivery && (
        <Menu
          label="When this message enters"
          align="right"
          drop="up"
          keepOpen
          panelClassName="opt-pop"
          summary={
            <span className="sl-seg" data-tip="When this message enters">
              {delivery.icons[delivery.value]}
              {delivery.options.find(([id]) => id === delivery.value)?.[1]}
              <ChevronDown size={10} className="chev" />
            </span>
          }
        >
          {delivery.options.map(([id, title, desc]) => (
            <button key={id} type="button" className={cx('menu-item', id === delivery.value && 'current')} onClick={() => delivery.set(id)}>
              <span className="opt-text">
                <span className="opt-title">{title}</span>
                <span className="opt-desc">{desc}</span>
              </span>
            </button>
          ))}
        </Menu>
      )}
    </div>
  );
}
