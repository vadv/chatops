// Where a job's name in the timeline takes you (§8.2): the job itself while it is still
// scheduled, and the list when it is not — a one-shot reminder is gone the moment it fires.
import { cleanup, render, screen, waitFor } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import { store } from '../../lib/store';
import type { Job } from '../../lib/types';
import { Injections, openInjections, openNewInjection } from './Injections';

const job: Job = {
  id: 'j1',
  thread: 't1',
  target: 'thread',
  chat: 'c1',
  name: 'check-in',
  schedule: 'every 1d',
  schedule_text: 'Every day',
  enabled: true,
  if_busy: 'skip',
  created: '2026-12-01T10:00:00Z',
  updated: '2026-12-01T10:00:00Z',
  next_run: '2999-01-01T00:00:00Z',
  last_run: null,
  last_status: null,
  runs: 0,
  prompt: 'are you there?',
  thread_title: 'Ops',
  chat_title: 'OPS',
  kind: 'message',
  last_output: null,
  failures: 0,
  state: null,
} as Job;

function open() {
  store.state = { ...store.state, jobs: { j1: job } };
  render(<Injections thread="t1" />);
}

afterEach(() => {
  cleanup();
  store.state = { ...store.state, jobs: {} };
});

describe('openInjections', () => {
  it('opens the job when it is still scheduled', async () => {
    open();
    openInjections(job);
    await waitFor(() => expect(screen.getByText('Edit injection')).toBeInTheDocument());
    expect(screen.getByDisplayValue('check-in')).toBeInTheDocument();
  });

  it('falls back to the list when the job is gone', async () => {
    open();
    openInjections();
    await waitFor(() => expect(screen.getByText('Scheduled injections')).toBeInTheDocument());
  });

  it('opens a new injection with the message prefilled', async () => {
    open();
    openNewInjection('are you there?');
    await waitFor(() => expect(screen.getByText('New injection')).toBeInTheDocument());
    expect(screen.getByDisplayValue('are you there?')).toBeInTheDocument();
  });
});
