// The chat's own tools: one click opens that chat's panel — scoped to the chat and its
// threads — and nothing is fetched, nor another chat's data loaded, before the click.

import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { api } from '../lib/api';
import { store } from '../lib/store';
import type { ChatMeta, Job, ThreadMeta } from '../lib/types';
import type { State } from '../lib/store';
import { ChatActions } from './ChatActions';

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
  it('names the chat on its buttons, counts its injections, and fetches nothing before a click', () => {
    render(<ChatActions chat={ops} currentThread="t1" />);
    expect(screen.getByRole('button', { name: 'Files — OPS' })).toBeTruthy();
    expect(screen.getByRole('button', { name: 'Secrets — OPS' })).toBeTruthy();
    const schedule = screen.getByRole('button', { name: 'Schedule — OPS' });
    expect(schedule.textContent).toContain('1');
    expect(api.workspace).not.toHaveBeenCalled();
    expect(api.secrets).not.toHaveBeenCalled();
    expect(api.containers).not.toHaveBeenCalled();
    expect(api.shells).not.toHaveBeenCalled();
  });

  it('opens the clicked chat’s files in a modal titled with the action, and no other chat’s', async () => {
    render(
      <>
        <ChatActions chat={ops} currentThread="t1" />
        <ChatActions chat={home} currentThread="t3" />
      </>,
    );
    fireEvent.click(screen.getByRole('button', { name: 'Files — HOME' }));
    await waitFor(() => expect(api.workspace).toHaveBeenCalledWith('home'));
    expect(api.workspace).not.toHaveBeenCalledWith('ops');
    expect(screen.getByRole('heading', { name: 'Files · HOME' })).toBeTruthy();
    // The rail's other facilities stay out of it: no container or shell fetch.
    expect(api.containers).not.toHaveBeenCalled();
    expect(api.shells).not.toHaveBeenCalled();
  });

  it('closes back to the toolbar, thread and list untouched', () => {
    render(<ChatActions chat={ops} currentThread="t1" />);
    fireEvent.click(screen.getByRole('button', { name: 'Files — OPS' }));
    expect(screen.getByRole('heading', { name: 'Files · OPS' })).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: 'Close' }));
    expect(screen.queryByRole('heading', { name: 'Files · OPS' })).toBeNull();
    expect(screen.getByRole('button', { name: 'Files — OPS' })).toBeTruthy();
  });

  it('schedules only the clicked chat’s injections', () => {
    render(<ChatActions chat={ops} currentThread="t1" />);
    fireEvent.click(screen.getByRole('button', { name: 'Schedule — OPS' }));
    expect(screen.getByText('edge-watch')).toBeTruthy();
    expect(screen.queryByText('home-watch')).toBeNull();
  });

  it('picks this chat’s thread for a new injection — the one in view when it is the chat’s', () => {
    render(<ChatActions chat={ops} currentThread="t1" />);
    fireEvent.click(screen.getByRole('button', { name: 'Schedule — OPS' }));
    fireEvent.click(screen.getByRole('button', { name: 'New injection' }));
    const picker = screen.getByRole('combobox') as HTMLSelectElement;
    expect([...picker.options].map((o) => o.value)).toEqual(['t1', 't2']);
    expect(picker.value).toBe('t1');
  });

  it('falls back to the first open thread when the thread in view belongs to another chat', () => {
    render(<ChatActions chat={ops} currentThread="t3" />);
    fireEvent.click(screen.getByRole('button', { name: 'Schedule — OPS' }));
    fireEvent.click(screen.getByRole('button', { name: 'New injection' }));
    const picker = screen.getByRole('combobox') as HTMLSelectElement;
    expect(picker.value).toBe('t1');
  });

  it('edits an injection as it is, on the chat’s own thread', () => {
    render(<ChatActions chat={ops} currentThread="t1" />);
    fireEvent.click(screen.getByRole('button', { name: 'Schedule — OPS' }));
    fireEvent.click(screen.getByText('edge-watch'));
    const picker = screen.getByRole('combobox') as HTMLSelectElement;
    expect(picker.value).toBe('t1');
    expect(screen.getByText('If the thread is busy at that moment')).toBeTruthy();
  });

  it('says so when the chat has no thread to schedule', () => {
    render(<ChatActions chat={empty} />);
    fireEvent.click(screen.getByRole('button', { name: 'Schedule — EMPTY' }));
    expect(screen.getByText('No thread to schedule')).toBeTruthy();
  });

  it('opens secrets scoped to the clicked chat', async () => {
    render(
      <>
        <ChatActions chat={ops} currentThread="t1" />
        <ChatActions chat={home} currentThread="t3" />
      </>,
    );
    fireEvent.click(screen.getByRole('button', { name: 'Secrets — HOME' }));
    await waitFor(() => expect(api.secrets).toHaveBeenCalledWith('home'));
    expect(api.secrets).not.toHaveBeenCalledWith('ops');
  });
});
