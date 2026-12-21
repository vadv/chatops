// Opening tools in the resources view stays scoped to that chat and its threads.

import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { api } from '../lib/api';
import { store } from '../lib/store';
import type { ChatMeta, Job, ThreadMeta } from '../lib/types';
import type { State } from '../lib/store';
import { ChatSchedule } from './ChatSchedule';
import { ChatRail } from './rail/ChatRail';

vi.mock('../lib/api', () => ({
  api: { containers: vi.fn(), shells: vi.fn(), secrets: vi.fn(), workspace: vi.fn() },
  messageOf: String,
}));

const ops: ChatMeta = { id: 'ops', title: 'OPS', prompt: '', mode: 'act', categories: [], created: '', updated: '' };
const home: ChatMeta = { id: 'home', title: 'HOME', prompt: '', mode: 'plan', categories: [], created: '', updated: '' };
const empty: ChatMeta = { id: 'empty', title: 'EMPTY', prompt: '', mode: 'plan', categories: [], created: '', updated: '' };

const thread = (id: string, chat: string, title: string, status: ThreadMeta['status'], updated: string): ThreadMeta => ({
  id,
  chat,
  title,
  status,
  provider: '',
  phase: null,
  created: updated,
  updated,
  digest_upto: 0,
  last_error: null,
  waiting_for_user: null,
  queue: [],
  blocks: 0,
  last_seq: 0,
});

const job = (id: string, chat: string, threadId: string, name: string, threadTitle: string): Job => ({
  id,
  thread: threadId,
  target: 'thread',
  chat,
  name,
  schedule: '0 6 * * *',
  schedule_text: 'Every day at 06:00',
  enabled: true,
  if_busy: 'skip',
  created: '2026-12-01T10:00:00Z',
  updated: '2026-12-01T11:00:00Z',
  next_run: '2999-01-01T00:00:00Z',
  last_run: null,
  last_status: null,
  runs: 0,
  prompt: `wake ${name}`,
  thread_title: threadTitle,
  chat_title: chat.toUpperCase(),
  kind: 'message',
  last_output: null,
  failures: 0,
  state: null,
});

beforeEach(() => {
  store.state = {
    ...store.state,
    chats: [ops, home, empty],
    threads: {
      // t1 is the newer of OPS's two: the picker lists newest first, and it is the open one.
      t1: thread('t1', 'ops', 'Ops', 'idle', '2026-12-02T10:00:00Z'),
      t2: thread('t2', 'ops', 'Old ops', 'closed', '2026-12-01T10:00:00Z'),
      t3: thread('t3', 'home', 'Home', 'idle', '2026-12-02T09:00:00Z'),
    },
    jobs: {
      j1: job('j1', 'ops', 't1', 'edge-watch', 'Ops'),
      j2: job('j2', 'home', 't3', 'home-watch', 'Home'),
    },
    memoryVersion: { ops: 1, home: 1 },
    secretsVersion: { ops: 1, home: 1 },
    containersVersion: { ops: 1, home: 1 },
  } as State;
  vi.mocked(api.workspace)
    .mockClear()
    .mockResolvedValue({ entries: [], exists: true } as never);
  vi.mocked(api.secrets)
    .mockClear()
    .mockResolvedValue({ secrets: [], shared: null, key: {} } as never);
  vi.mocked(api.containers)
    .mockClear()
    .mockResolvedValue({ containers: [], engine: 'up' } as never);
  vi.mocked(api.shells)
    .mockClear()
    .mockResolvedValue({ shells: [] } as never);
});

afterEach(cleanup);

describe('the chat’s tools', () => {
  it('opens only this chat’s files, in place', async () => {
    render(<ChatRail chat={home} state={store.state} onBack={vi.fn()} />);
    expect(api.workspace).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole('button', { name: /^Files/ }));
    await waitFor(() => expect(api.workspace).toHaveBeenCalledWith('home'));
    expect(api.workspace).not.toHaveBeenCalledWith('ops');
  });

  it('schedules only the clicked chat’s injections', () => {
    render(<ChatSchedule chat={ops} state={store.state} currentThread="t1" />);
    expect(screen.getByText('edge-watch')).toBeTruthy();
    expect(screen.queryByText('home-watch')).toBeNull();
  });

  it('picks this chat’s thread for a new injection — the one in view when it is the chat’s', () => {
    render(<ChatRail chat={ops} state={store.state} currentThread="t1" onBack={vi.fn()} />);
    fireEvent.click(screen.getByRole('button', { name: 'Manage schedule' }));
    fireEvent.click(screen.getByRole('button', { name: 'New injection' }));
    const picker = screen.getByRole('combobox') as HTMLSelectElement;
    expect([...picker.options].map((o) => o.value)).toEqual(['t1', 't2']);
    expect(picker.value).toBe('t1');
  });

  it('falls back to the first open thread when the thread in view belongs to another chat', () => {
    render(<ChatSchedule chat={ops} state={store.state} currentThread="t3" />);
    fireEvent.click(screen.getByRole('button', { name: 'New injection' }));
    const picker = screen.getByRole('combobox') as HTMLSelectElement;
    expect(picker.value).toBe('t1');
  });

  it('edits an injection as it is, on the chat’s own thread', () => {
    render(<ChatRail chat={ops} state={store.state} currentThread="t1" onBack={vi.fn()} />);
    fireEvent.click(screen.getByText('edge-watch'));
    const picker = screen.getByRole('combobox') as HTMLSelectElement;
    expect(picker.value).toBe('t1');
    expect(screen.getByText('If the thread is busy at that moment')).toBeTruthy();
  });

  it('says so when the chat has no thread to schedule', () => {
    render(<ChatSchedule chat={empty} state={store.state} />);
    expect(screen.getByText('No thread to schedule')).toBeTruthy();
  });

  it('opens secrets scoped to the clicked chat', async () => {
    render(<ChatRail chat={home} state={store.state} onBack={vi.fn()} />);
    fireEvent.click(screen.getByRole('button', { name: 'Manage secrets' }));
    expect(screen.getByRole('heading', { name: 'Secrets · HOME' })).toBeTruthy();
    await waitFor(() => expect(api.secrets).toHaveBeenCalledWith('home'));
    expect(api.secrets).not.toHaveBeenCalledWith('ops');
  });
});
