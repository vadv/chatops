// One injection: is it on, when is the next run, how did the last one go.

import { CalendarClock, ChevronDown, ChevronUp, Pause, Pencil, Play, Trash2 } from 'lucide-react';
import { api, messageOf } from '../../lib/api';
import { confirm } from '../../lib/confirm';
import { cx } from '../../lib/cx';
import { countdown, relTime, timeOfDay } from '../../lib/format';
import type { Job } from '../../lib/types';
import { toast } from '../../lib/toasts';
import { useState } from 'react';
import { Button, Menu, Spinner, useNow } from '../ui';

const STATUS: Record<string, string> = {
  injected: 'injected',
  skipped: 'skipped, the thread was busy',
  failed: 'failed to inject',
  'thread closed': 'not injected, the thread is closed',
  'thread gone': 'the thread is gone',
};

/// A script's runs, in words.
const SCRIPT_STATUS: Record<string, string> = {
  ran: 'ran, injected nothing',
  injected: 'ran and injected',
  skipped: 'skipped',
  failed: 'failed',
  timeout: 'ran out of time',
  running: 'running',
};

export const statusText = (status: string | null, kind?: string) =>
  (kind === 'script' && status && SCRIPT_STATUS[status]) || (status && STATUS[status]) || status || 'never run';

/// Last runs that mean the injection is not reaching the thread at all — or that its
/// script stopped working.
const TROUBLE = ['failed', 'thread closed', 'thread gone', 'timeout'];

export async function runJob(job: Job) {
  try {
    const after: Job | { error: { message: string } } = await api.runJob(job.id);
    if ('error' in after) {
      toast(after.error.message, 'error');
      return;
    }
    const injected = after.last_status === 'injected';
    // A script says what it did: its first line is the news.
    const said = after.kind === 'script' ? after.last_output?.split('\n')[0] : undefined;
    const news = said ? ` — ${said.length > 140 ? `${said.slice(0, 140)}…` : said}` : '';
    toast(
      injected
        ? `“${job.name}” injected into “${job.thread_title || 'thread'}”${news}`
        : `“${job.name}”: ${statusText(after.last_status, after.kind)}${news}`,
      injected ? 'ok' : 'info',
    );
  } catch (err) {
    toast(messageOf(err), 'error');
  }
}

export async function toggleJob(job: Job) {
  try {
    await api.updateJob(job.id, { enabled: !job.enabled });
    toast(job.enabled ? `“${job.name}” paused` : `“${job.name}” switched back on`, 'ok');
  } catch (err) {
    toast(messageOf(err), 'error');
  }
}

export function JobCard({ job, onEdit, showThread }: { job: Job; onEdit: (job: Job) => void; showThread?: boolean }) {
  const now = useNow(15_000, true);
  const [open, setOpen] = useState(false);
  const script = job.kind === 'script';
  // The script's own words, before the trace of its calls.
  const [said, calls] = (job.last_output ?? '').split('\n— calls:\n');
  const failing = script && job.failures > 0 && (job.last_status === 'failed' || job.last_status === 'timeout');
  const running = job.last_status === 'running';

  async function remove() {
    if (!(await confirm(`Delete “${job.name}”? What it already put into the thread stays there.`, 'Delete'))) return;
    try {
      await api.deleteJob(job.id);
    } catch (err) {
      toast(messageOf(err), 'error');
    }
  }

  const next = !job.enabled
    ? 'paused'
    : job.next_run
      ? `next ${countdown(job.next_run, now)} · ${timeOfDay(job.next_run)} UTC`
      : 'no next run';
  const last = job.last_run ? `last ${statusText(job.last_status, job.kind)} · ${relTime(job.last_run, now)}` : 'never run';

  return (
    <article className={cx('job', !job.enabled && 'paused', TROUBLE.includes(job.last_status ?? '') && 'trouble')}>
      <button
        type="button"
        className="job-head"
        onClick={() => void toggleJob(job)}
        data-tip={job.enabled ? 'Click to pause' : 'Click to switch on'}
      >
        <span className={cx('job-light', job.enabled ? 'on' : 'off')} />
        <span className="job-name ellipsis">{job.name}</span>
        {script && <span className="job-kind">script</span>}
        <span className="job-runs num">{job.runs === 1 ? '1 run' : `${job.runs} runs`}</span>
      </button>
      <div className="job-when">
        <span className="job-schedule ellipsis" data-tip={job.schedule}>
          {job.schedule_text}
        </span>
        <span className={cx('job-next num', !job.enabled && 'paused')}>{next}</span>
      </div>
      {script ? (
        <>
          <pre className="job-output" data-tip={open ? undefined : 'Click to open the whole output'}>
            {said || 'has not run yet'}
          </pre>
          {(calls || open) && (
            <button type="button" className="job-output-more" onClick={() => setOpen(!open)}>
              {open ? <ChevronUp size={12} /> : <ChevronDown size={12} />}
              {open ? 'Less' : 'The calls it made'}
            </button>
          )}
          {open && calls && <pre className="job-output calls">{calls}</pre>}
          {failing && <p className="job-failing">failed {job.failures} times in a row — the thread is told every third</p>}
        </>
      ) : (
        <p className="job-prompt">{job.prompt}</p>
      )}
      <div className="job-foot">
        <span className="job-last num" data-tip={job.last_run ?? undefined}>
          {showThread && (
            <span className="job-where">
              <CalendarClock size={11} /> {job.thread_title || 'untitled'}
              {job.chat_title ? ` · ${job.chat_title}` : ''}
            </span>
          )}
          {last}
        </span>
        <span className="job-run">
          {running && <Spinner size={12} />}
          <Button size="s" variant="ghost" icon={<Play size={12} />} disabled={running} onClick={() => void runJob(job)}>
            Run
          </Button>
        </span>
        <Menu label="Injection actions">
          <button type="button" className="menu-item" onClick={() => void toggleJob(job)}>
            {job.enabled ? <Pause size={13} /> : <Play size={13} />}
            {job.enabled ? 'Pause' : 'Switch on'}
          </button>
          <button type="button" className="menu-item" onClick={() => onEdit(job)}>
            <Pencil size={13} /> Edit
          </button>
          <div className="menu-sep" />
          <button type="button" className="menu-item danger" onClick={() => void remove()}>
            <Trash2 size={13} /> Delete
          </button>
        </Menu>
      </div>
    </article>
  );
}

export function EmptyJobs({ onStart, wide }: { onStart: () => void; wide?: boolean }) {
  return (
    <div className={cx('jobs-empty', wide && 'wide')}>
      <div className="empty-icon">
        <CalendarClock size={20} />
      </div>
      <h2>Nothing scheduled</h2>
      <p>
        An injection puts a message into a thread on a schedule — a nightly check, a morning report, a poll every few minutes — and the
        thread works on it in the background.
      </p>
      <Button variant="primary" icon={<CalendarClock size={14} />} onClick={onStart}>
        New injection
      </Button>
    </div>
  );
}
