// What the thread costs and who it asks, on one 24px line under the composer (§7). Every
// segment is a value and opens the home of that value: the model opens its picker, the context
// and the cache open the breakdown, the agent opens the chat's settings.

import { AlertTriangle, Check, ChevronDown } from 'lucide-react';
import type { ReactNode } from 'react';
import { compact, duration } from '../../lib/format';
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
 * What this thread's model looks like: the name, or what is wrong with it. A thread asks exactly
 * the server its record names and nothing else — the service default preselects new threads but
 * answers no existing one — so an empty `provider` means nothing has been chosen and the thread
 * refuses to run, while a name no server now carries is gone. Both wait on the operator to pick.
 */
export function modelState(provider: string | null | undefined, names: string[]): ModelState {
  if (!provider) return { kind: 'none' };
  if (!names.includes(provider)) return { kind: 'bad', name: provider, why: 'gone' };
  return { kind: 'ok', name: provider };
}

/** Whether a server owes a key the operator has not stored. The built-in model and a server on
 *  this machine need none: "no key" beside them would read as a fault that is not there. */
function wantsKey(p: Provider): boolean {
  if (p.mock) return false;
  try {
    return !/^(localhost|127\.0\.0\.1|0\.0\.0\.0|\[::1\]|::1)$/i.test(new URL(p.base_url).hostname);
  } catch {
    return true;
  }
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

type UsageLike = { input: number | null; output?: number | null; cached?: number | null };

/** The whole thread's cache ledger: what was sent, reused, re-read, generated and how long it took,
 *  summed over the assistant turns that carry a reading. `cold` counts the reads after the first that
 *  came back mostly uncached — normal on a best-effort cloud router, a sign the prefix was rewritten or
 *  evicted on a server that should keep it. */
export type CacheTotals = { input: number; cached: number; output: number; ms: number; turns: number; cold: number };

export function cacheTotals(blocks: { kind: string; ms?: number; usage?: UsageLike }[]): CacheTotals {
  let input = 0;
  let cached = 0;
  let output = 0;
  let ms = 0;
  let turns = 0;
  let cold = 0;
  for (const b of blocks) {
    if (b.kind !== 'assistant') continue;
    const u = b.usage;
    if (!u || u.input == null || u.input <= 0 || u.cached == null) continue;
    turns += 1;
    input += u.input;
    cached += u.cached;
    output += u.output ?? 0;
    ms += b.ms ?? 0;
    if (turns > 1 && u.cached < u.input * 0.9) cold += 1;
  }
  return { input, cached, output, ms, turns, cold };
}

/** The average share of the thread's prompts served from the prefix cache, or null before the first
 *  reply. A calm average over the whole thread, not a pass/fail on the last call. */
export function cacheShare(blocks: { kind: string; usage?: { input: number | null; cached?: number | null } }[]) {
  const t = cacheTotals(blocks);
  return t.input > 0 ? { cached: t.cached, input: t.input } : null;
}

/** The cache ledger opened from the status line: the whole thread's totals, and a tick per model
 *  call whose height is the share the server reused — the cold start, the warming and any sudden miss
 *  read as a shape rather than a number to interpret. */
export function CacheBreakdown({ blocks }: { blocks: { seq: number; kind: string; ms?: number; usage?: UsageLike }[] }) {
  const t = cacheTotals(blocks);
  if (t.turns === 0) return <p className="ctx-foot">No model call has reported its usage yet.</p>;
  const pct = Math.round((t.cached / t.input) * 100);
  const fresh = t.input - t.cached;
  const reads = blocks.filter((b) => b.kind === 'assistant' && b.usage?.input != null && b.usage.input > 0 && b.usage.cached != null);
  const rows: [string, string][] = [
    ['Sent', compact(t.input)],
    ['Cached', compact(t.cached)],
    ['Re-read', compact(fresh)],
    ['Generated', compact(t.output)],
    ['Time', duration(t.ms)],
    ['Turns', t.cold > 0 ? `${t.turns} · ${t.cold} cold` : `${t.turns}`],
  ];
  return (
    <>
      <div className="ctx-head">
        <span>Prefix cache</span>
        <span className="num">{pct}% reused</span>
      </div>
      <div className="ctx-bar">
        <span style={{ width: `${pct}%` }} />
      </div>
      <dl className="cache-totals">
        {rows.map(([label, value]) => (
          <div key={label}>
            <dt>{label}</dt>
            <dd className="num">{value}</dd>
          </div>
        ))}
      </dl>
      <div className="cache-strip">
        {reads.map((b) => {
          const u = b.usage!;
          const share = Math.round((u.cached! / u.input!) * 100);
          return (
            <span key={b.seq} className="cache-col" data-tip={`#${b.seq} · ${compact(u.input!)} sent · ${share}% cached`}>
              <span className="cache-hit" style={{ height: `${share}%` }} />
            </span>
          );
        })}
      </div>
      <div className="cache-legend">
        <span>
          <i className="hit" /> reused
        </span>
        <span>
          <i className="fresh" /> re-read
        </span>
        <span className="cache-legend-note">per call</span>
      </div>
      <p className="ctx-foot">First tick is always cold. A later dip means the prefix changed or the cache dropped it.</p>
    </>
  );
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
  nextTurn,
}: {
  model: ModelState;
  providers: Provider[];
  /** The name the picker shows as chosen, ahead of the service's answer to a change. */
  choice: string | null;
  onPick: (name: string) => void;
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
  /** True when the server was changed mid-turn: the running turn keeps its server, so the pick
   * belongs to the next one, and the chip says so. */
  nextTurn?: boolean;
}) {
  const state = useStoreState();
  const defaultName = state.providers?.default ?? '';
  const blocks = useThread(thread).blocks;
  const health = providerHealth(Object.values(state.threads), model.kind === 'none' ? undefined : model.name);
  const parts = contextParts(report, blocks);
  const cache = cacheShare(blocks);
  const share = report && report.window > 0 ? Math.min(1, report.estimated / report.window) : 0;
  // Past four fifths the window is the thing to watch; past 95% it has to be folded now.
  const level = share > 0.95 ? 'full' : share > 0.8 ? 'high' : 'ok';
  const agentTitle = state.prompts?.find((p) => p.id === agent)?.title;

  return (
    <div className="statusline">
      {/* One click picks and the menu is done — a list of commands, not an editor. It opens to
          the left: it hangs under the first segment, and to the right it would cover the rail. */}
      <Menu
        label="The server this thread asks"
        drop="up"
        align="left"
        panelClassName="setup-pop"
        summary={
          <span
            className={cx('sl-seg', model.kind !== 'ok' && 'bad')}
            data-tip={
              model.kind === 'none'
                ? 'This thread has no server yet — pick one to let it run'
                : model.kind === 'bad'
                  ? 'The server this thread names is gone — pick another'
                  : 'The server this thread asks'
            }
          >
            {model.kind === 'none' ? (
              <AlertTriangle size={11} />
            ) : (
              <span className="sl-dot" data-health={model.kind === 'bad' ? 'failed' : (health?.kind ?? 'ok')} />
            )}
            <span className="sl-label">Provider</span>
            <span className="ellipsis">{model.kind === 'none' ? 'no model — choose one' : model.name}</span>
            {model.kind === 'bad' && <span className="sl-why"> · gone</span>}
            {model.kind === 'ok' && health?.kind === 'refused' && <span className="sl-why"> · {health.code}</span>}
            {nextTurn && <span className="sl-why"> · next turn</span>}
            <ChevronDown size={10} className="chev" />
          </span>
        }
      >
        <div className="menu-title">Model</div>
        {providers.length === 0 ? (
          <button type="button" className="menu-item" onClick={() => navigate('/admin/model')}>
            <span className="opt-text">
              <span className="opt-title">No servers yet</span>
              <span className="opt-desc">Add one under Admin → Model</span>
            </span>
          </button>
        ) : (
          providers.map((p) => (
            <button key={p.name} type="button" className={cx('menu-item', p.name === choice && 'current')} onClick={() => onPick(p.name)}>
              <span className="opt-mark">{p.name === choice && <Check size={12} />}</span>
              <span className="opt-text">
                <span className="opt-title">
                  {p.name}
                  {p.name === defaultName && <span className="opt-default">default</span>}
                </span>
                <span className="opt-sub mono">
                  {p.model}
                  {p.key_hint ? ` · key ${p.key_hint}` : wantsKey(p) ? ' · no key' : ''}
                </span>
              </span>
            </button>
          ))
        )}
      </Menu>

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

      {cache && (
        <Menu
          label="Cache reuse"
          drop="up"
          keepOpen
          panelClassName="cache-pop"
          summary={
            <span className="sl-seg num" data-tip="Cache reuse over the thread">
              cache {Math.round((cache.cached / cache.input) * 100)}%
              <ChevronDown size={10} className="chev" />
            </span>
          }
        >
          <CacheBreakdown blocks={blocks} />
        </Menu>
      )}

      {agentTitle && chat && (
        <button type="button" className="sl-seg" data-tip="The chat's system prompt" onClick={() => navigate(`/c/${chat}/settings`)}>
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
