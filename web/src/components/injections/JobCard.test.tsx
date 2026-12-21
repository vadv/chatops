// A script by schedule on its card: said to be a script, its last output in a few lines,
// its failures named — and the rail's words for its runs.

import { fireEvent, render, screen } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import { toasts } from '../../lib/toasts';
import type { Job } from '../../lib/types';
import { JobCard, runJob, statusText } from './JobCard';

const job = (over: Partial<Job>): Job => ({
  id: 'j1',
  thread: 't1',
  target: 'thread',
  chat: 'c1',
  name: 'Watch the edge',
  schedule: 'every 1h',
  schedule_text: 'Every hour',
  enabled: true,
  if_busy: 'queue',
  created: '2026-12-01T10:00:00Z',
  updated: '2026-12-01T11:00:00Z',
  next_run: '2999-01-01T00:00:00Z',
  last_run: '2026-12-01T11:00:00Z',
  last_status: 'ran',
  runs: 3,
  prompt: 'return 1',
  thread_title: 'Ops',
  chat_title: 'OPS',
  kind: 'script',
  last_output: null,
  failures: 0,
  state: null,
  ...over,
});

afterEach(() => {
  vi.unstubAllGlobals();
  toasts.list = [];
});

it('says of a script in words of its own', () => {
  expect(statusText('ran', 'script')).toBe('ran, injected nothing');
  expect(statusText('injected', 'script')).toBe('ran and injected');
  expect(statusText('timeout', 'script')).toBe('ran out of time');
  expect(statusText('running', 'script')).toBe('running');
  expect(statusText('failed', 'script')).toBe('failed');
  // A message keeps its words.
  expect(statusText('failed', 'message')).toBe('failed to inject');
  expect(statusText(null)).toBe('never run');
});

it('shows a script as one, with its last output', () => {
  render(
    <JobCard
      job={job({ last_output: 'seen 3 alerts\n— calls:\n→ GET https://am/api/v2/alerts\n← 200 in 120 ms, 4.1 KB' })}
      onEdit={vi.fn()}
    />,
  );
  expect(screen.getByText('script')).toBeInTheDocument();
  expect(screen.getByText(/seen 3 alerts/)).toBeInTheDocument();
  // The trace is a click away.
  expect(screen.getByRole('button', { name: /The calls it made/ })).toBeInTheDocument();
  expect(screen.queryByText(/→ GET https:\/\/am/)).not.toBeInTheDocument();
  fireEvent.click(screen.getByRole('button', { name: /The calls it made/ }));
  expect(screen.getByText(/→ GET https:\/\/am/)).toBeInTheDocument();
  expect(screen.getByText(/last ran, injected nothing/)).toBeInTheDocument();
});

it('names a script that keeps failing', () => {
  render(<JobCard job={job({ last_status: 'failed', failures: 2, last_output: 'script:1: boom' })} onEdit={vi.fn()} />);
  expect(screen.getByText(/failed 2 times in a row/)).toBeInTheDocument();
});

it('a message shows its text, as before', () => {
  render(<JobCard job={job({ kind: 'message', prompt: 'Check the certificates', last_status: 'injected' })} onEdit={vi.fn()} />);
  expect(screen.getByText('Check the certificates')).toBeInTheDocument();
  expect(screen.queryByText('script')).not.toBeInTheDocument();
});

it('reports a fresh destination instead of the owner thread after Run', async () => {
  localStorage.setItem('chat.key', 'k');
  const fresh = job({ target: 'new_thread', last_status: 'injected' });
  vi.stubGlobal(
    'fetch',
    vi.fn(async () => new Response(JSON.stringify(fresh), { status: 200 })),
  );
  await runJob(fresh);
  expect(toasts.list.at(-1)?.message).toContain('injected into a new thread in “OPS”');
  expect(toasts.list.at(-1)?.message).not.toContain('Ops');
});
