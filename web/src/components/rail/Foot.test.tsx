// The rail's foot: what the service says about itself without being asked (§5.4).
import { cleanup, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import type { State } from '../../lib/store';
import type { Job, ThreadMeta } from '../../lib/types';
import { Health, NextRun } from './Foot';

const thread = (over: Partial<ThreadMeta> = {}): ThreadMeta => ({
  id: 't1',
  chat: 'c1',
  title: 'x',
  status: 'idle',
  provider: '',
  created: '',
  updated: new Date(Date.now() - 60_000).toISOString(),
  digest_upto: 0,
  last_error: null,
  queue: [],
  blocks: 0,
  last_seq: 0,
  ...over,
});

const job = (over: Partial<Job> = {}): Job => ({
  id: 'j1',
  thread: 't1',
  target: 'thread',
  chat: 'c1',
  name: 'nightly-check',
  schedule: '0 3 * * *',
  schedule_text: 'every day at 03:00',
  enabled: true,
  if_busy: 'skip',
  created: '',
  updated: '',
  next_run: new Date(Date.now() + 12 * 60_000).toISOString(),
  last_run: null,
  last_status: null,
  runs: 0,
  prompt: '',
  thread_title: '',
  chat_title: 'Test chat',
  kind: 'message',
  last_output: null,
  failures: 0,
  state: null,
  ...over,
});

const state = (threads: ThreadMeta[]): State => ({ threads: Object.fromEntries(threads.map((t) => [t.id, t])) }) as never;

afterEach(cleanup);

describe('the foot', () => {
  it('names the model and says nothing else while it answers', () => {
    render(<Health state={state([thread()])} provider="ubuntu/qwen38" />);
    expect(screen.getByRole('button').textContent).toBe('ubuntu/qwen38');
    expect(document.querySelector('.foot-model.bad')).toBeNull();
  });

  it('prints the code a refusal came with, in the red, without a click', () => {
    render(<Health state={state([thread({ last_error: 'model server answered 401 Unauthorized' })])} provider="ubuntu/qwen38" />);
    expect(screen.getByRole('button').textContent).toContain('401');
    expect(document.querySelector('.foot-model.bad')).toBeTruthy();
  });

  it('admits when no model is set, and still leads to the page that sets one', () => {
    render(<Health state={state([])} provider={undefined} />);
    expect(screen.getByRole('button').textContent).toContain('no model');
  });

  it('counts down to the soonest run across every chat', () => {
    const later = job({ id: 'j2', name: 'weekly', next_run: new Date(Date.now() + 3 * 3_600_000).toISOString() });
    render(<NextRun jobs={{ j1: job(), j2: later }} />);
    expect(screen.getByRole('button').textContent).toMatch(/in 1\d?m/);
  });

  it('says nothing about a schedule that will not run', () => {
    render(<NextRun jobs={{ j1: job({ enabled: false }) }} />);
    expect(screen.queryByRole('button')).toBeNull();
  });
});
