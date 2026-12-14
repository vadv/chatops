// The chat's one settings sheet (§3): the agent it runs on, what it may do, where it lives, and
// how to take it away. It replaced a page with six tabs, so it holds only what a chat is
// configured by — everything else is in the rail.
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { api } from '../lib/api';
import { navigate } from '../lib/router';
import { toast } from '../lib/toasts';
import type { ChatDetail, ChatMeta, ThreadMeta } from '../lib/types';
import { ChatSettings } from './ChatSettings';

import { exportThread } from '../lib/actions';
vi.mock('../lib/actions', () => ({ exportThread: vi.fn(), deleteChat: vi.fn() }));

vi.mock('../lib/api', () => ({
  api: { chat: vi.fn(), patchChat: vi.fn(), containers: vi.fn(), secrets: vi.fn() },
  messageOf: (e: unknown) => String(e),
}));
// The real origin helpers, a mocked navigate: what close() does with the address is the test's.
vi.mock('../lib/router', async (importOriginal) => ({
  ...(await importOriginal<typeof import('../lib/router')>()),
  navigate: vi.fn(),
}));
vi.mock('../lib/toasts', () => ({ toast: vi.fn() }));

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
  jobs: {},
  containersVersion: {},
  secretsVersion: {},
} as never;

vi.mock('../lib/store', () => ({
  useStoreState: () => state,
  threadsOf: (s: { threads: Record<string, ThreadMeta> }) => Object.values(s.threads),
}));

beforeEach(() => {
  localStorage.clear();
  history.replaceState(null, '', '/');
  vi.mocked(api.chat).mockResolvedValue({ description: 'house rules', threads: [] } as never);
  vi.mocked(api.patchChat).mockResolvedValue({} as never);
  vi.mocked(api.containers).mockResolvedValue({ containers: [{}, {}] } as never);
  vi.mocked(api.secrets).mockResolvedValue({ secrets: [{}] } as never);
});
afterEach(cleanup);

/** The sheet is open and the addition has loaded. */
async function openSheet() {
  render(<ChatSettings id="c1" />);
  const box = (await screen.findByLabelText('Chat description')) as HTMLTextAreaElement;
  await waitFor(() => expect(box.value).toBe('house rules'));
  return box;
}

describe('the settings sheet', () => {
  it('holds exactly the four things a chat is configured by', () => {
    render(<ChatSettings id="c1" />);
    expect([...document.querySelectorAll('.settings-sheet h2')].map((h) => h.textContent?.trim())).toEqual([
      'Agent',
      'Mode and tools',
      'Data',
      'Danger zone',
    ]);
  });

  it('reads the addition to the prompt from the service, not from the list', async () => {
    render(<ChatSettings id="c1" />);
    const box = (await screen.findByLabelText('Chat description')) as HTMLTextAreaElement;
    await waitFor(() => expect(box.value).toBe('house rules'));
  });

  it('does not rewrite the addition just by being opened', async () => {
    render(<ChatSettings id="c1" />);
    await waitFor(() => expect(api.chat).toHaveBeenCalled());
    await new Promise((r) => setTimeout(r, 700));
    expect(api.patchChat).not.toHaveBeenCalled();
  });

  it('writes the addition when it changes', async () => {
    const box = await openSheet();
    fireEvent.change(box, { target: { value: 'house rules, and be brief' } });
    await waitFor(() => expect(api.patchChat).toHaveBeenCalledWith('c1', { description: 'house rules, and be brief' }));
  });

  it('defaults to the originating conversation and still exports if Docker is unavailable', async () => {
    history.replaceState({ from: '/t/t4' }, '', '/c/c1/settings');
    vi.mocked(api.containers).mockRejectedValueOnce(new Error('offline'));
    await openSheet();
    expect(await screen.findByText('5 threads · 1 secret')).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: 'Export Markdown' }));
    expect(exportThread).toHaveBeenCalledWith('t4', 't4');
  });

  it('exports the chosen conversation, not a path or just one of the first four', async () => {
    await openSheet();
    expect(await screen.findByText('5 threads · 2 containers · 1 secret')).toBeTruthy();
    expect(screen.queryByText(/chats\/c1\//)).toBeNull();
    fireEvent.change(screen.getByLabelText('Conversation to export'), { target: { value: 't5' } });
    fireEvent.click(screen.getByRole('button', { name: 'Export Markdown' }));
    expect(exportThread).toHaveBeenCalledWith('t5', 't5');
  });

  it('will not take typing before the addition has loaded', async () => {
    vi.mocked(api.chat).mockReturnValueOnce(new Promise<ChatDetail>(() => {}));
    render(<ChatSettings id="c1" />);
    const box = screen.getByLabelText('Chat description') as HTMLTextAreaElement;
    expect(box.disabled).toBe(true);
    await new Promise((r) => setTimeout(r, 700));
    expect(api.patchChat).not.toHaveBeenCalled();
  });
});

describe('the addition is not lost on the way out', () => {
  it('flushes the draft when the sheet closes before the debounce fires', async () => {
    history.pushState(null, '', '/t/t1');
    history.pushState({ from: '/t/t1' }, '', '/c/c1/settings');
    const box = await openSheet();
    fireEvent.change(box, { target: { value: 'quick note' } });
    fireEvent.click(screen.getByRole('button', { name: 'Close' }));
    await waitFor(() => expect(api.patchChat).toHaveBeenCalledWith('c1', { description: 'quick note' }));
    // The router pushed the entry with its origin: closing steps back over it, and the thread
    // returns — the next Back leaves for good instead of meeting the sheet again.
    await waitFor(() => expect(location.pathname).toBe('/t/t1'));
    expect(navigate).not.toHaveBeenCalled();
  });

  it('sends the draft when the sheet goes away without a closing click', async () => {
    const { unmount } = render(<ChatSettings id="c1" />);
    const box = (await screen.findByLabelText('Chat description')) as HTMLTextAreaElement;
    await waitFor(() => expect(box.value).toBe('house rules'));
    fireEvent.change(box, { target: { value: 'on the way out' } });
    unmount();
    await waitFor(() => expect(api.patchChat).toHaveBeenCalledWith('c1', { description: 'on the way out' }));
  });

  it('keeps the sheet and the draft when the save behind a close fails, and does not retry on its own', async () => {
    vi.mocked(api.patchChat).mockRejectedValue(new Error('offline'));
    const box = await openSheet();
    fireEvent.change(box, { target: { value: 'do not lose me' } });
    fireEvent.click(screen.getByRole('button', { name: 'Close' }));
    await waitFor(() => expect(api.patchChat).toHaveBeenCalledTimes(1));
    await waitFor(() => expect(toast).toHaveBeenCalledWith(expect.stringContaining('offline'), 'error'));
    // The dialog stays, the draft stays, and nothing is sent again on its own.
    expect(document.querySelector('.dialog')).toBeTruthy();
    expect(box.value).toBe('do not lose me');
    await new Promise((r) => setTimeout(r, 700));
    expect(api.patchChat).toHaveBeenCalledTimes(1);
    // A second, deliberate close tries once more.
    fireEvent.click(screen.getByRole('button', { name: 'Close' }));
    await waitFor(() => expect(api.patchChat).toHaveBeenCalledTimes(2));
    expect(box.value).toBe('do not lose me');
  });

  it('does not send the addition twice when a settled sheet is closed', async () => {
    const box = await openSheet();
    fireEvent.change(box, { target: { value: 'settled' } });
    await waitFor(() => expect(api.patchChat).toHaveBeenCalledWith('c1', { description: 'settled' }));
    fireEvent.click(screen.getByRole('button', { name: 'Close' }));
    await waitFor(() => expect(navigate).toHaveBeenCalledWith('/', true));
    await new Promise((r) => setTimeout(r, 700));
    expect(api.patchChat).toHaveBeenCalledTimes(1);
  });
});

describe('the addition survives the service being slow', () => {
  it('sends the newest draft and never writes an older answer back over it', async () => {
    let release!: (value: unknown) => void;
    vi.mocked(api.patchChat).mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          release = () => resolve({} as never);
        }),
    );
    const box = await openSheet();
    fireEvent.change(box, { target: { value: 'first' } });
    await waitFor(() => expect(api.patchChat).toHaveBeenCalledTimes(1)); // the debounce fired; the save is in flight
    fireEvent.change(box, { target: { value: 'second' } });
    release({});
    await waitFor(() => expect(box.value).toBe('second')); // the older answer did not write back
    await waitFor(() => expect(api.patchChat).toHaveBeenCalledTimes(2)); // the newest draft gets its own pass
    expect(api.patchChat).toHaveBeenLastCalledWith('c1', { description: 'second' });
  });

  it('closes behind a save in flight without sending the draft twice', async () => {
    let release!: (value: unknown) => void;
    vi.mocked(api.patchChat).mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          release = () => resolve({} as never);
        }),
    );
    const box = await openSheet();
    fireEvent.change(box, { target: { value: 'in flight' } });
    await waitFor(() => expect(api.patchChat).toHaveBeenCalledTimes(1));
    fireEvent.click(screen.getByRole('button', { name: 'Close' }));
    release({});
    await waitFor(() => expect(navigate).toHaveBeenCalledWith('/', true));
    expect(api.patchChat).toHaveBeenCalledTimes(1); // the close waited for the save, it did not add one
  });

  it('sends the latest draft once, after the save in flight, when the sheet is unmounted mid-edit', async () => {
    let release!: (value: unknown) => void;
    vi.mocked(api.patchChat).mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          release = () => resolve({} as never);
        }),
    );
    const { unmount } = render(<ChatSettings id="c1" />);
    const box = (await screen.findByLabelText('Chat description')) as HTMLTextAreaElement;
    await waitFor(() => expect(box.value).toBe('house rules'));
    fireEvent.change(box, { target: { value: 'first' } });
    await waitFor(() => expect(api.patchChat).toHaveBeenCalledTimes(1)); // the debounce fired; the save is in flight
    fireEvent.change(box, { target: { value: 'second' } });
    unmount();
    await new Promise((r) => setTimeout(r, 50));
    expect(api.patchChat).toHaveBeenCalledTimes(1); // the unmount waited for the save; it added none
    release({});
    await waitFor(() => expect(api.patchChat).toHaveBeenCalledTimes(2));
    expect(api.patchChat).toHaveBeenLastCalledWith('c1', { description: 'second' });
  });

  it('sends the reverted text after the save in flight, not beside it', async () => {
    let release!: (value: unknown) => void;
    vi.mocked(api.patchChat).mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          release = () => resolve({} as never);
        }),
    );
    const { unmount } = render(<ChatSettings id="c1" />);
    const box = (await screen.findByLabelText('Chat description')) as HTMLTextAreaElement;
    await waitFor(() => expect(box.value).toBe('house rules'));
    fireEvent.change(box, { target: { value: 'changed' } });
    await waitFor(() => expect(api.patchChat).toHaveBeenCalledTimes(1));
    fireEvent.change(box, { target: { value: 'house rules' } }); // back to the initial text
    unmount();
    await new Promise((r) => setTimeout(r, 50));
    expect(api.patchChat).toHaveBeenCalledTimes(1);
    release({});
    await waitFor(() => expect(api.patchChat).toHaveBeenCalledTimes(2));
    expect(api.patchChat).toHaveBeenLastCalledWith('c1', { description: 'house rules' });
  });

  it('does not navigate again when Back takes the sheet away while a close is waiting', async () => {
    history.pushState(null, '', '/t/t1');
    history.pushState({ from: '/t/t1' }, '', '/c/c1/settings');
    let release!: (value: unknown) => void;
    vi.mocked(api.patchChat).mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          release = () => resolve({} as never);
        }),
    );
    const { unmount } = render(<ChatSettings id="c1" />);
    const box = (await screen.findByLabelText('Chat description')) as HTMLTextAreaElement;
    await waitFor(() => expect(box.value).toBe('house rules'));
    fireEvent.change(box, { target: { value: 'slow' } });
    await waitFor(() => expect(api.patchChat).toHaveBeenCalledTimes(1));
    fireEvent.click(screen.getByRole('button', { name: 'Close' }));
    unmount(); // Back took the sheet away while the close waited for the save
    release({});
    await new Promise((r) => setTimeout(r, 50));
    expect(api.patchChat).toHaveBeenCalledTimes(1); // the close waited; it added none
    expect(navigate).not.toHaveBeenCalled();
    expect(location.pathname).toBe('/c/c1/settings'); // the way out already happened
  });
});
