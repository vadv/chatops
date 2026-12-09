// The schedule as a table (§9.2). Seven columns and 32px rows, because what an operator checks here
// is a list of when things happen — not one job's story. The story is a row that opens.

import { Check, ChevronDown, ChevronRight, Pencil, Play, Trash2, X } from 'lucide-react';
import { useState } from 'react';
import { api, messageOf } from '../../lib/api';
import { cx } from '../../lib/cx';
import { countdown, relTime, timeOfDay } from '../../lib/format';
import { confirm } from '../../lib/confirm';
import { toast } from '../../lib/toasts';
import { navigate } from '../../lib/router';
import { Button, Menu, Spinner, useNow } from '../ui';
import type { Job } from '../../lib/types';
import { runJob, toggleJob } from './JobCard';

const TROUBLE = ['failed', 'thread closed', 'thread gone', 'timeout'];

// Nine cells and nine headings: a row with one more cell than the header grows a column the
// header does not name.
const COLS = ['', '', 'Name', 'Where', 'Schedule', 'Next', 'Last', 'Kind', ''] as const;

/** The last run as a mark and a moment: ✓ or ✕, then when. */
function Last({ job, now }: { job: Job; now: number }) {
  if (!job.last_run) return <span className="jobs-last never">never</span>;
  const bad = TROUBLE.includes(job.last_status ?? '');
  const Mark = bad ? X : Check;
  return (
    <span className={cx('jobs-last', bad && 'bad')} data-tip={job.last_run}>
      <Mark size={12} />
      <span className="num">{relTime(job.last_run, now)}</span>
    </span>
  );
}

export function JobRow({ job, onEdit }: { job: Job; onEdit: (job: Job) => void }) {
  const now = useNow(15_000, true);
  const [open, setOpen] = useState(false);
  const script = job.kind === 'script';
  const running = job.last_status === 'running';
  const trouble = TROUBLE.includes(job.last_status ?? '');
  // The script's own words, before the trace of its calls.
  const [said, calls] = (job.last_output ?? '').split('\n— calls:\n');

  async function remove() {
    if (!(await confirm(`Delete “${job.name}”? What it already put into the thread stays there.`, 'Delete'))) return;
    try {
      await api.deleteJob(job.id);
    } catch (err) {
      toast(messageOf(err), 'error');
    }
  }

  const next = !job.enabled ? 'paused' : job.next_run ? `${countdown(job.next_run, now)} · ${timeOfDay(job.next_run)}` : '—';

  return (
    <>
      <tr className={cx('jobs-row', !job.enabled && 'paused', trouble && 'trouble', open && 'open')}>
        <td>
          <button
            type="button"
            className="jobs-toggle"
            aria-expanded={open}
            aria-label={open ? `Hide ${job.name}` : `Show ${job.name}`}
            onClick={() => setOpen(!open)}
          >
            {open ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
          </button>
        </td>
        <td>
          <button
            type="button"
            className="jobs-light-btn"
            data-tip={job.enabled ? 'Click to pause' : 'Click to switch on'}
            aria-label={job.enabled ? `Pause ${job.name}` : `Switch on ${job.name}`}
            onClick={() => void toggleJob(job)}
          >
            <span className={cx('job-light', job.enabled ? 'on' : 'off')} />
          </button>
        </td>
        <td className="jobs-name">
          <button type="button" className="jobs-name-btn ellipsis" onClick={() => navigate(`/t/${job.thread}`)}>
            {job.name}
          </button>
        </td>
        <td className="ellipsis jobs-where">
          {job.chat_title ? `${job.chat_title} › ` : ''}
          {job.thread_title || 'untitled'}
        </td>
        <td className="jobs-schedule ellipsis" data-tip={job.schedule}>
          {job.schedule_text}
          {/* The cron itself, in grey: the words are what is read, the expression is what is checked. */}
          {job.schedule !== job.schedule_text && <span className="jobs-cron mono">{job.schedule}</span>}
        </td>
        <td className={cx('num jobs-next', !job.enabled && 'paused')}>{next}</td>
        <td>
          <Last job={job} now={now} />
        </td>
        <td className="jobs-kind">{script ? 'script' : 'message'}</td>
        <td className="jobs-act">
          {running && <Spinner size={12} />}
          <Button size="s" variant="ghost" icon={<Play size={12} />} disabled={running} onClick={() => void runJob(job)}>
            Run
          </Button>
          <Button size="s" variant="ghost" icon={<Pencil size={12} />} onClick={() => onEdit(job)}>
            Edit
          </Button>
          <Menu label="Injection actions">
            <div className="menu-sep" />
            <button type="button" className="menu-item danger" onClick={() => void remove()}>
              <Trash2 size={13} /> Delete
            </button>
          </Menu>
        </td>
      </tr>
      {open && (
        <tr className="jobs-detail">
          <td colSpan={COLS.length}>
            {script ? (
              <>
                <pre className="job-output">{said || 'has not run yet'}</pre>
                {calls && <pre className="job-output calls">{calls}</pre>}
                {job.failures > 0 && <p className="job-failing">failed {job.failures} times in a row — the thread is told every third</p>}
              </>
            ) : (
              <p className="job-prompt">{job.prompt}</p>
            )}
          </td>
        </tr>
      )}
    </>
  );
}

export function JobsTable({ jobs, onEdit }: { jobs: Job[]; onEdit: (job: Job) => void }) {
  return (
    <table className="jobs-table">
      {/* One <col> per heading, so `table-layout: fixed` has something to size against. The two
          columns that may give are named; the rest take what they need. */}
      <colgroup>
        {COLS.map((c, i) => (
          <col key={i} className={c === 'Where' ? 'where' : c === 'Schedule' ? 'schedule' : undefined} />
        ))}
      </colgroup>
      <thead>
        <tr>
          {COLS.map((c, i) => (
            <th key={i} scope="col">
              {c}
            </th>
          ))}
        </tr>
      </thead>
      <tbody>
        {jobs.map((job) => (
          <JobRow key={job.id} job={job} onEdit={onEdit} />
        ))}
      </tbody>
    </table>
  );
}
