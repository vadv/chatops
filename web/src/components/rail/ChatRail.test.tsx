// The resources view's contract (ui-redesign §5.3): it stands in the column for the conversation
// list, says which chat it is about, and fetches the chat's things only when it is asked for.
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { api } from '../../lib/api';
import type { State } from '../../lib/store';
import type { ChatMeta, Container, Job, ShellInfo, ThreadMeta } from '../../lib/types';
import { ChatRail } from './ChatRail';

vi.mock('../../lib/api', () => ({
  api: { containers: vi.fn(), shells: vi.fn(), openShell: vi.fn(), secrets: vi.fn(), workspace: vi.fn() },
  messageOf: String,
}));

const chat: ChatMeta = { id: 'c1', title: 'Test chat', prompt: 'p1', mode: 'plan', categories: [], created: '', updated: '' };

const thread = (id: string, status: ThreadMeta['status'], title: string): ThreadMeta => ({
  id,
  chat: 'c1',
  title,
  status,
  provider: '',
  phase: null,
  created: new Date(Date.now() - 60_000).toISOString(),
  updated: new Date(Date.now() - 60_000).toISOString(),
  digest_upto: 0,
  last_error: null,
  waiting_for_user: null,
  queue: [],
  blocks: 0,
  last_seq: 0,
});

const container: Container = {
  name: 'shell-test',
  id: 'abc123',
  image: 'alpine',
  state: 'running',
  status: 'Up 2 days',
  role: 'workspace',
  command: null,
  ports: [5432],
  secrets: [],
  workspace: true,
  internet: false,
  thread: null,
  exit_code: null,
};

const shell: ShellInfo = { id: 's-1', name: 'shell-test', created: new Date(Date.now() - 300_000).toISOString(), exited: false };

const job: Job = {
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
  prompt: 'check',
  thread_title: '',
  chat_title: 'Test chat',
  kind: 'message',
  last_output: null,
  failures: 0,
  state: null,
};

function state(over: Record<string, unknown> = {}) {
  return {
    chats: [chat],
    threads: Object.fromEntries([thread('t1', 'idle', 'first'), thread('t2', 'closed', 'second')].map((t) => [t.id, t])),
    prompts: [{ id: 'p1', title: 'Ops engineer', description: '', body: '' }],
    jobs: { j1: job },
    seen: {},
    containersVersion: { c1: 1 },
    secretsVersion: { c1: 1 },
    memoryVersion: { c1: 1 },
    ...over,
  } as unknown as State;
}

const onBack = vi.fn();

beforeEach(() => {
  localStorage.clear();
  onBack.mockClear();
  vi.mocked(api.containers).mockResolvedValue({ containers: [container], engine: 'up' } as never);
  vi.mocked(api.shells).mockResolvedValue({ shells: [shell] } as never);
  vi.mocked(api.secrets).mockResolvedValue({ secrets: [], shared: null, key: {} } as never);
  vi.mocked(api.workspace).mockResolvedValue({
    entries: [{ path: 'memory/a.md', dir: false, link: false, size: 10 }],
    exists: true,
  } as never);
});
afterEach(cleanup);

describe('the resources view', () => {
  it('names the chat and offers the way back to the conversations', () => {
    render(<ChatRail chat={chat} state={state()} onBack={onBack} />);
    expect(screen.getByRole('heading', { name: 'Test chat' })).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: 'All chats' }));
    expect(onBack).toHaveBeenCalledTimes(1);
  });

  it('lists what the chat owns, each with its own count — and no threads', async () => {
    render(<ChatRail chat={chat} state={state()} onBack={onBack} />);
    const labels = [...document.querySelectorAll('.rail-block-label')].map((e) => e.textContent);
    expect(labels).toEqual(['Files', 'Containers', 'Schedule', 'Secrets']);
    await waitFor(() => expect(screen.getByText('Ops engineer')).toBeTruthy());
  });

  it('says what a container is doing and shows the port it publishes', async () => {
    render(<ChatRail chat={chat} state={state()} onBack={onBack} />);
    await waitFor(() => expect(screen.getByText('shell-test')).toBeTruthy());
    const row = screen.getByText('shell-test').closest('.rail-item');
    expect(row?.textContent).toContain('Up 2 days');
    expect(row?.textContent).toContain(':5432');
  });

  it('counts down to the next run of a scheduled thing', async () => {
    render(<ChatRail chat={chat} state={state()} onBack={onBack} />);
    await waitFor(() => expect(screen.getByText('nightly-check').closest('.rail-item')?.textContent).toMatch(/in \d+m/));
  });

  it('fetches the chat once, and again when the service says it changed', async () => {
    const s = state();
    const { rerender } = render(<ChatRail chat={chat} state={s} onBack={onBack} />);
    await waitFor(() => expect(api.containers).toHaveBeenCalledTimes(1));
    rerender(<ChatRail chat={chat} state={state({ containersVersion: { c1: 2 } })} onBack={onBack} />);
    await waitFor(() => expect(api.containers).toHaveBeenCalledTimes(2));
  });

  it('asks for the chat once, not on a timer, and leaves the file listing to the tree', async () => {
    render(<ChatRail chat={chat} state={state()} onBack={onBack} />);
    await waitFor(() => expect(api.containers).toHaveBeenCalledTimes(1));
    await new Promise((r) => {
      setTimeout(r, 30);
    });
    expect(api.containers).toHaveBeenCalledTimes(1);
    expect(api.shells).toHaveBeenCalledTimes(1);
    expect(api.secrets).toHaveBeenCalledTimes(1);
    // The Files section is folded: the listing belongs to the tree, and the tree is not mounted.
    expect(api.workspace).not.toHaveBeenCalled();
  });

  it('fetches the file listing only when the section is opened', async () => {
    render(<ChatRail chat={chat} state={state()} onBack={onBack} />);
    const files = screen.getByRole('button', { name: /^files/i });
    fireEvent.click(files);
    await waitFor(() => expect(api.workspace).toHaveBeenCalledTimes(1));
    // Folded again: the section's default stands for the tests that follow.
    fireEvent.click(files);
    await waitFor(() => expect(files.getAttribute('aria-expanded')).toBe('false'));
  });

  it('unfolds the section someone asked the rail to show, without spending a fetch on the rest', () => {
    render(<ChatRail chat={chat} state={state()} request={{ chat: chat.id, section: 'secrets' }} onBack={onBack} />);
    // The secrets block is open because it was asked for, though it was folded by default.
    const secrets = screen.getByRole('button', { name: /^secrets/i });
    expect(secrets.getAttribute('aria-expanded')).toBe('true');
    expect(screen.getByText('Add a secret…')).toBeTruthy();
    expect(api.workspace).not.toHaveBeenCalled();
    fireEvent.click(secrets);
    expect(secrets.getAttribute('aria-expanded')).toBe('false');
  });

  it('creates and selects a second terminal under the right container, then switches back by id', async () => {
    const second = { ...shell, id: 's-2' };
    vi.mocked(api.openShell).mockResolvedValue(second);
    render(<ChatRail chat={chat} state={state()} currentThread="t1" onBack={onBack} />);
    fireEvent.click(await screen.findByRole('button', { name: 'New terminal in shell-test' }));
    const active = await screen.findByRole('button', { name: 'Terminal 2 in shell-test' });
    expect(active.getAttribute('aria-current')).toBe('true');
    expect(api.openShell).toHaveBeenCalledWith(chat.id, container.name);
    vi.mocked(api.shells).mockResolvedValue({ shells: [shell, second] });
    const first = screen.getByRole('button', { name: 'Terminal 1 in shell-test' });
    fireEvent.click(first);
    await waitFor(() => expect(first.getAttribute('aria-current')).toBe('true'));
    expect(active.getAttribute('aria-current')).toBeNull();
    expect(api.openShell).toHaveBeenCalledTimes(1);
  });
});
