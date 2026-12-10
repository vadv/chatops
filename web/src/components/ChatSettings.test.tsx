// The chat's one settings sheet (§3): the agent it runs on, what it may do, where it lives, and
// how to take it away. It replaced a page with six tabs, so it holds only what a chat is
// configured by — everything else is in the rail.
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { api } from '../lib/api';
import type { ChatMeta, ThreadMeta } from '../lib/types';
import { ChatSettings } from './ChatSettings';

vi.mock('../lib/api', () => ({
  api: { chat: vi.fn(), patchChat: vi.fn() },
  messageOf: (e: unknown) => String(e),
}));
vi.mock('../lib/router', () => ({ navigate: vi.fn() }));

const chat: ChatMeta = { id: 'c1', title: 'Test chat', prompt: 'p1', mode: 'plan', categories: [], created: '', updated: '' };
const thread = (id: string): ThreadMeta => ({
  id,
  chat: 'c1',
  title: id,
  status: 'idle',
  created: '',
  updated: '',
  digest_upto: 0,
  last_error: null,
  queue: [],
  blocks: 0,
  last_seq: 0,
});

const state = {
  chats: [chat],
  threads: Object.fromEntries(['t1', 't2', 't3', 't4', 't5'].map((id) => [id, thread(id)])),
  prompts: [
    { id: 'p1', title: 'Ops engineer', description: '', body: '' },
    { id: 'p2', title: 'Reviewer', description: '', body: '' },
  ],
  seen: {},
  tools: [],
} as never;

vi.mock('../lib/store', () => ({
  useStoreState: () => state,
  threadsOf: (s: { threads: Record<string, ThreadMeta> }) => Object.values(s.threads),
}));

beforeEach(() => {
  localStorage.clear();
  vi.mocked(api.chat).mockResolvedValue({ description: 'house rules', threads: [] } as never);
  vi.mocked(api.patchChat).mockResolvedValue({} as never);
});
afterEach(cleanup);

describe('the settings sheet', () => {
  it('holds exactly the four things a chat is configured by', () => {
    render(<ChatSettings id="c1" />);
    expect([...document.querySelectorAll('.settings-sheet h2')].map((h) => h.textContent?.trim())).toEqual([
      'Agent',
      'Mode and tools',
      'On disk',
      'Danger zone',
    ]);
  });

  it('reads the addition to the prompt from the service, not from the list', async () => {
    render(<ChatSettings id="c1" />);
    const box = (await screen.findByLabelText('Addition to the prompt')) as HTMLTextAreaElement;
    await waitFor(() => expect(box.value).toBe('house rules'));
  });

  it('does not rewrite the addition just by being opened', async () => {
    render(<ChatSettings id="c1" />);
    await waitFor(() => expect(api.chat).toHaveBeenCalled());
    await new Promise((r) => setTimeout(r, 700));
    expect(api.patchChat).not.toHaveBeenCalled();
  });

  it('writes the addition when it changes, and says where the chat lives on disk', async () => {
    render(<ChatSettings id="c1" />);
    const box = (await screen.findByLabelText('Addition to the prompt')) as HTMLTextAreaElement;
    await waitFor(() => expect(box.value).toBe('house rules'));
    fireEvent.change(box, { target: { value: 'house rules, and be brief' } });
    await waitFor(() => expect(api.patchChat).toHaveBeenCalledWith('c1', { description: 'house rules, and be brief' }));
    expect(screen.getAllByText(/chats\/c1\/workspace\//).length).toBe(2);
    expect(screen.getByText(/… and 1 more threads/)).toBeTruthy();
  });
});
