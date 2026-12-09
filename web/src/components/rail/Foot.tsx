// The rail's one line of health (§5.4): is the service reachable, is the model answering, and
// when the next scheduled thing runs — the three facts that decide whether what is on screen is
// worth acting on. Nothing green is printed: a light nobody has earned means nothing, so a
// healthy model says only its name and the connection says nothing at all until it drops.

import { CalendarClock, Cpu, Keyboard, Settings as SettingsIcon } from 'lucide-react';
import { navigate } from '../../lib/router';
import { providerHealth } from '../../lib/signals';
import { allThreads } from '../../lib/store';
import type { State } from '../../lib/store';
import type { Job } from '../../lib/types';
import { countdown } from '../../lib/format';
import { FreshnessChip } from '../FreshnessChip';
import { useNow } from '../ui';

/** Is the model the service turns to answering? A refusal is red and one click from being fixed. */
export function Health({ state, provider }: { state: State; provider?: string }) {
  const health = providerHealth(allThreads(state.threads), provider);
  if (!provider) {
    return (
      <button
        type="button"
        className="foot-model offl"
        onClick={() => navigate('/admin/model')}
        data-tip="No model is set — open the model page"
      >
        <Cpu size={13} />
        <span className="ellipsis">no model</span>
      </button>
    );
  }
  const bad = health?.kind === 'refused' || health?.kind === 'failed';
  return (
    <button
      type="button"
      className={`foot-model${bad ? ' bad' : ''}`}
      onClick={() => navigate('/admin/model')}
      data-tip={
        health?.kind === 'refused'
          ? `The model refused with ${health.code}. Open the model page.`
          : health?.kind === 'failed'
            ? 'The last turn on this model failed. Open the model page.'
            : 'The model new threads turn to.'
      }
    >
      <Cpu size={13} />
      <span className="ellipsis">{provider}</span>
      {health?.kind === 'refused' && <span className="num foot-code">{health.code}</span>}
      {health?.kind === 'failed' && <span className="foot-code">failed</span>}
    </button>
  );
}

/** The soonest run across every chat, because that is the one the operator would miss. */
export function NextRun({ jobs }: { jobs: Record<string, Job> }) {
  const soonest = Object.values(jobs)
    .filter((j) => j.enabled && j.next_run)
    .sort((a, b) => (a.next_run ?? '').localeCompare(b.next_run ?? ''))[0];
  // Ticking, like the table: a countdown that only moved on a store event sat still for minutes.
  const now = useNow(15_000, Boolean(soonest));
  if (!soonest) return null;
  return (
    <button type="button" className="foot-run" onClick={() => navigate('/jobs')} data-tip={`${soonest.name} · ${soonest.schedule_text}`}>
      <CalendarClock size={13} />
      <span className="num">{countdown(soonest.next_run as string, now)}</span>
    </button>
  );
}

/** The foot is four things wide; the freshness warning is one of them and the last. */
export function Foot({ state, provider, onHelp }: { state: State; provider?: string; onHelp: () => void }) {
  return (
    <div className="sidebar-foot">
      <Health state={state} provider={provider} />
      <NextRun jobs={state.jobs} />
      <FreshnessChip />
      <button type="button" className="icon-btn icon-btn-s" onClick={() => navigate('/admin')} data-tip="Admin" aria-label="Admin">
        <SettingsIcon size={14} />
      </button>
      <button type="button" className="icon-btn icon-btn-s" onClick={onHelp} data-tip="Keyboard shortcuts" aria-label="Keyboard shortcuts">
        <Keyboard size={14} />
      </button>
    </div>
  );
}
