// §9.2: the schedule is a table. What is checked here is the part a screenshot hides — that every
// row has as many cells as the header has columns, and that the columns the plan names are there.

import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { Job } from '../../lib/types';
import { JobsTable } from './JobsTable';

vi.mock('../../lib/api', () => ({
  api: { deleteJob: vi.fn().mockResolvedValue(undefined), runJob: vi.fn().mockResolvedValue({}) },
  messageOf: (e: unknown) => String(e),
}));

const job = (over: Partial<Job> = {}): Job =>
  ({
    id: 'j1',
    thread: 't1',
    chat: 'c1',
    name: 'nightly-check',
    schedule: '0 6 * * *',
    schedule_text: 'every day at 06:00',
    enabled: true,
    if_busy: 'skip',
    kind: 'message',
    prompt: 'Summarise what changed overnight.',
    created: '',
    updated: '',
    next_run: new Date(Date.now() + 3_600_000).toISOString(),
    last_run: null,
    last_status: null,
    last_output: null,
    runs: 0,
    failures: 0,
    thread_title: 'probe one',
    chat_title: 'Main',
    ...over,
  }) as Job;

afterEach(cleanup);

describe('the schedule table', () => {
  it('gives every row as many cells as the header has columns', () => {
    // A row with one more cell than the header grows a column the header does not name, and the
    // table comes out wider than its panel.
    render(<JobsTable jobs={[job(), job({ id: 'j2', name: 'weekly' })]} onEdit={() => {}} />);
    const head = document.querySelectorAll('th').length;
    for (const row of document.querySelectorAll('.jobs-row')) expect(row.children.length).toBe(head);
    // And the <col> per column, which is what `table-layout: fixed` sizes against.
    expect(document.querySelectorAll('col').length).toBe(head);
  });

  it('names the columns §9.2 asks for, in order', () => {
    render(<JobsTable jobs={[job()]} onEdit={() => {}} />);
    const head = [...document.querySelectorAll('th')].map((e) => e.textContent?.trim());
    // The two unnamed cells are the expander and the on/off light; §9.2 does not name them.
    expect(head.slice(2, -1)).toEqual(['Name', 'Where', 'Schedule', 'Next', 'Last', 'Kind']);
    expect(head[0]).toBe('');
  });

  it('shows where the job goes as chat › thread, and the cron after the words', () => {
    render(<JobsTable jobs={[job()]} onEdit={() => {}} />);
    expect(document.querySelector('.jobs-where')?.textContent).toContain('Main › probe one');
    // The words are what is read; the expression is what is checked, so it follows them.
    const schedule = document.querySelector('.jobs-schedule');
    expect(schedule?.textContent).toContain('every day at 06:00');
    expect(schedule?.querySelector('.jobs-cron')?.textContent).toBe('0 6 * * *');
  });

  it('marks the last run, and says so when there was none', () => {
    const { unmount } = render(<JobsTable jobs={[job()]} onEdit={() => {}} />);
    expect(document.querySelector('.jobs-last.never')?.textContent).toBe('never');
    unmount();

    render(<JobsTable jobs={[job({ last_run: new Date().toISOString(), last_status: 'failed' })]} onEdit={() => {}} />);
    expect(document.querySelector('.jobs-last.bad')).not.toBeNull();
  });

  it("keeps the job's own story in the row it opens, not in a second view", () => {
    render(<JobsTable jobs={[job()]} onEdit={() => {}} />);
    expect(document.querySelector('.jobs-detail')).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: 'Show nightly-check' }));
    expect(document.querySelector('.jobs-detail .job-prompt')?.textContent).toContain('overnight');
    fireEvent.click(screen.getByRole('button', { name: 'Hide nightly-check' }));
    expect(document.querySelector('.jobs-detail')).toBeNull();
  });

  it('says which kind a job is', () => {
    render(<JobsTable jobs={[job(), job({ id: 'j2', kind: 'script' })]} onEdit={() => {}} />);
    const kinds = [...document.querySelectorAll('.jobs-kind')].map((e) => e.textContent);
    expect(kinds).toEqual(['message', 'script']);
  });
});
