// The column in navigation mode (ui-redesign §5.1–5.3): a quiet list of chats that opens onto
// its threads without ever navigating, a filter that answers across every chat at once, and the
// chat's resources one labelled click away in the same column — fetched only when asked for.
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { startChat } from '../lib/actions';
import { api } from '../lib/api';
import { prefs } from '../lib/prefs';
import { openRail } from '../lib/rail';
import type { State } from '../lib/store';
import type { ChatMeta, ThreadMeta } from '../lib/types';
import { Sidebar } from './Sidebar';

vi.mock('../lib/api', () => ({
  api: {
    containers: vi.fn(),
    shells: vi.fn(),
    secrets: vi.fn(),
    workspace: vi.fn(),
    patchThread: vi.fn(),
    patchChat: vi.fn(),
  },
  messageOf: String,
}));

vi.mock('../lib/actions', () => ({
  deleteChat: vi.fn(),
  deleteThread: vi.fn(),
  startChat: vi.fn(),
  startThread: vi.fn(),
  stopThread: vi.fn(),
  toggleThreadClosed: vi.fn(),
}));

// The route the column reads: a box each test points at the page under test.
const routeBox: { parts: string[] } = { parts: [] };
vi.mock('../lib/router', () => ({
  navigate: vi.fn(),
  useRoute: () => ({ path: '', parts: routeBox.parts, params: new URLSearchParams() }),
}));

// The column's own state: open and wide unless a test says otherwise.
const shellBox: { current: { open: boolean; width: number; drawer: boolean } } = {
  current: { open: true, width: 292, drawer: false },
};
// The two hooks the mocked modules hand out, created before the mocks are registered.
const { toggleSidebar, paletteShow } = vi.hoisted(() => ({ toggleSidebar: vi.fn(), paletteShow: vi.fn() }));
vi.mock('../lib/shell', async (orig) => {
  const real = await orig<typeof import('../lib/shell')>();
  return { ...real, useSidebar: () => shellBox.current, narrow: () => false, toggleSidebar };
});

vi.mock('./Palette', () => ({ palette: { open: false, show: paletteShow } }));

vi.mock('../lib/toasts', () => ({ toast: vi.fn() }));

const storeBox: { current: State } = { current: {} as State };
vi.mock('../lib/store', async (orig) => {
  const real = await orig<typeof import('../lib/store')>();
  return { ...real, useStoreState: () => storeBox.current };
});

import { navigate } from '../lib/router';

const chat = (id: string, title: string): ChatMeta => ({
  id,
  title,
  prompt: 'p1',
  mode: 'plan',
  categories: [],
  created: '',
  updated: '',
});

const thread = (id: string, chatId: string, title: string, status: ThreadMeta['status']): ThreadMeta => ({
  id,
  chat: chatId,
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

// Two chats: one folded with a closed thread behind its archive line, one folded with a thread
// only the filter can reach without unfolding it.
function fixture(): State {
  const threads = [thread('t1', 'c1', 'first', 'idle'), thread('t2', 'c1', 'second', 'closed'), thread('t3', 'c2', 'deep dive', 'idle')];
  return {
    chats: [chat('c1', 'Test chat'), chat('c2', 'Research')],
    threads: Object.fromEntries(threads.map((t) => [t.id, t])),
    prompts: [{ id: 'p1', title: 'Ops engineer', description: '', body: '' }],
    jobs: {},
    seen: {},
    ready: true,
    stream: { up: true, changedAt: Date.now(), readAt: Date.now() },
    containersVersion: {},
    secretsVersion: {},
    memoryVersion: {},
  } as unknown as State;
}

const nav = vi.mocked(navigate);

beforeEach(() => {
  localStorage.clear();
  // The prefs store caches in memory: the key is reset through it, or the last
  // test's pins leak into the next one.
  prefs.set('chat.pinnedThreads', []);
  nav.mockClear();
  toggleSidebar.mockClear();
  paletteShow.mockClear();
  routeBox.parts = [];
  shellBox.current = { open: true, width: 292, drawer: false };
  storeBox.current = fixture();
  for (const fn of [api.containers, api.shells, api.secrets, api.workspace]) vi.mocked(fn).mockReset();
  vi.mocked(api.containers).mockResolvedValue({ containers: [], engine: 'up' } as never);
  vi.mocked(api.shells).mockResolvedValue({ shells: [] } as never);
  vi.mocked(api.secrets).mockResolvedValue({ secrets: [], shared: null, key: {} } as never);
  vi.mocked(api.workspace).mockResolvedValue({ entries: [], exists: true } as never);
});
afterEach(cleanup);

const filter = () => screen.getByLabelText('Search chats and threads') as HTMLInputElement;

describe('the column in navigation mode', () => {
  it('unfolds a chat onto its threads without navigating', () => {
    render(<Sidebar onHelp={vi.fn()} />);
    expect(screen.queryByText('first')).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: 'Unfold Test chat' }));
    expect(screen.getByText('first')).toBeTruthy();
    // Browsing must not interrupt the conversation on screen.
    expect(nav).not.toHaveBeenCalled();
  });

  it('opens the chat settings from the chat title, and the menu keeps its own routes', () => {
    render(<Sidebar onHelp={vi.fn()} />);
    // The highlighted name is the sheet itself: one click, no detour through the last thread.
    fireEvent.click(screen.getByText('Test chat').closest('button')!);
    expect(nav).toHaveBeenCalledWith('/c/c1/settings');
    const chatRow = screen.getByText('Test chat').closest<HTMLElement>('.chat-row')!;
    // The menu still opens the chat's last thread, and its settings.
    fireEvent.click(within(chatRow).getByRole('button', { name: 'Chat actions' }));
    fireEvent.click(screen.getByRole('button', { name: 'Open chat' }));
    expect(nav).toHaveBeenCalledWith('/c/c1');
    fireEvent.click(within(chatRow).getByRole('button', { name: 'Chat actions' }));
    fireEvent.click(screen.getByRole('button', { name: 'Settings' }));
    expect(nav).toHaveBeenCalledWith('/c/c1/settings');
  });

  it('keeps closed threads behind one archive line', () => {
    render(<Sidebar onHelp={vi.fn()} />);
    fireEvent.click(screen.getByRole('button', { name: 'Unfold Test chat' }));
    expect(screen.getByRole('button', { name: 'Show 1 closed' })).toBeTruthy();
    expect(screen.queryByText('second')).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: 'Show 1 closed' }));
    expect(screen.getByText('second')).toBeTruthy();
    expect(screen.getByRole('button', { name: 'Hide 1 closed' })).toBeTruthy();
  });

  it('answers the filter across every chat, collapsed and closed ones included', () => {
    render(<Sidebar onHelp={vi.fn()} />);
    fireEvent.change(filter(), { target: { value: 'deep' } });
    // The thread lives in a chat that is folded, and is found anyway.
    expect(screen.getByText('deep dive')).toBeTruthy();
    expect(screen.getByText('Research')).toBeTruthy();
    fireEvent.change(filter(), { target: { value: 'second' } });
    expect(screen.getByText('second')).toBeTruthy();
    expect(screen.getByText('closed')).toBeTruthy();
  });

  it('opens a matching chat from the filter straight to its settings', () => {
    render(<Sidebar onHelp={vi.fn()} />);
    fireEvent.change(filter(), { target: { value: 'Research' } });
    fireEvent.click(screen.getByText('Research').closest('button')!);
    expect(nav).toHaveBeenCalledWith('/c/c2/settings');
    expect(filter().value).toBe('');
  });

  it('opens a result where it lives and clears the filter', () => {
    render(<Sidebar onHelp={vi.fn()} />);
    fireEvent.change(filter(), { target: { value: 'deep' } });
    fireEvent.click(screen.getByText('deep dive').closest('button')!);
    expect(nav).toHaveBeenCalledWith('/t/t3');
    expect(filter().value).toBe('');
    // The chat unfolded to show where the result lives.
    expect(screen.getByRole('button', { name: 'Fold Research' })).toBeTruthy();
  });

  it('opens a closed result with its chat archived open', () => {
    render(<Sidebar onHelp={vi.fn()} />);
    fireEvent.change(filter(), { target: { value: 'second' } });
    fireEvent.click(screen.getByText('second').closest('button')!);
    expect(nav).toHaveBeenCalledWith('/t/t2');
    expect(filter().value).toBe('');
    expect(screen.getByRole('button', { name: 'Hide 1 closed' })).toBeTruthy();
  });

  it('never fetches a chat’s resources while navigating', async () => {
    render(<Sidebar onHelp={vi.fn()} />);
    fireEvent.click(screen.getByRole('button', { name: 'Unfold Test chat' }));
    fireEvent.change(filter(), { target: { value: 'deep' } });
    fireEvent.click(screen.getByText('deep dive').closest('button')!);
    await new Promise((r) => {
      setTimeout(r, 20);
    });
    expect(api.containers).not.toHaveBeenCalled();
    expect(api.shells).not.toHaveBeenCalled();
    expect(api.secrets).not.toHaveBeenCalled();
    expect(api.workspace).not.toHaveBeenCalled();
  });

  it('opens the chat’s resources in the same column, with a way back', async () => {
    render(<Sidebar onHelp={vi.fn()} />);
    fireEvent.click(screen.getByRole('button', { name: 'Resources of Test chat' }));
    expect(screen.getByRole('heading', { name: 'Test chat' })).toBeTruthy();
    expect(screen.getByRole('button', { name: /conversations/i })).toBeTruthy();
    // The conversation list stands down while the resources are up.
    expect(screen.queryByRole('button', { name: 'Unfold Research' })).toBeNull();
    await waitFor(() => expect(api.containers).toHaveBeenCalledTimes(1));
    fireEvent.click(screen.getByRole('button', { name: /conversations/i }));
    expect(screen.getByRole('button', { name: 'Unfold Research' })).toBeTruthy();
  });

  it('reveals the routed thread where it lives, even in a folded chat and its archive', () => {
    routeBox.parts = ['t', 't2']; // a closed thread of a chat nobody unfolded
    render(<Sidebar onHelp={vi.fn()} />);
    expect(screen.getByRole('button', { name: 'Fold Test chat' })).toBeTruthy();
    expect(screen.getByRole('button', { name: 'Hide 1 closed' })).toBeTruthy();
    expect(screen.getByText('second')).toBeTruthy();
  });

  it('shows itself when something outside asks for one chat’s resources', async () => {
    render(<Sidebar onHelp={vi.fn()} />);
    // Navigation mode spends nothing on any chat's resources.
    expect(api.containers).not.toHaveBeenCalled();
    act(() => openRail('c2', 'files'));
    await waitFor(() => expect(screen.getByRole('heading', { name: 'Research' })).toBeTruthy());
    // The asked section unfolds, and its listing is fetched on demand — not before.
    expect(screen.getByRole('button', { name: /^files/i }).getAttribute('aria-expanded')).toBe('true');
    await waitFor(() => expect(api.workspace).toHaveBeenCalledTimes(1));
  });

  it('arrives somewhere visible when asked from a hidden column', () => {
    shellBox.current = { open: false, width: 292, drawer: false };
    render(<Sidebar onHelp={vi.fn()} />);
    act(() => openRail('c1', 'containers'));
    expect(toggleSidebar).toHaveBeenCalled();
    expect(screen.getByRole('heading', { name: 'Test chat' })).toBeTruthy();
  });

  it('owes the reveal to a thread the load has not brought yet', async () => {
    const state = fixture();
    delete state.threads.t3; // the deep link names a thread the load has not answered with
    storeBox.current = state;
    routeBox.parts = ['t', 't3'];
    const scroll = vi.spyOn(Element.prototype, 'scrollIntoView').mockImplementation(() => {});
    const { rerender } = render(<Sidebar onHelp={vi.fn()} />);
    expect(screen.queryByText('deep dive')).toBeNull();
    // The load lands: the thread arrives, and the reveal is owed — not lost to an early claim.
    storeBox.current = { ...state, threads: { ...state.threads, t3: thread('t3', 'c2', 'deep dive', 'idle') } };
    rerender(<Sidebar onHelp={vi.fn()} />);
    expect(screen.getByRole('button', { name: 'Fold Research' })).toBeTruthy();
    await waitFor(() => expect(scroll).toHaveBeenCalled());
    scroll.mockRestore();
  });

  it('reveals the same thread again when the route returns to it', () => {
    routeBox.parts = ['t', 't1'];
    const { rerender } = render(<Sidebar onHelp={vi.fn()} />);
    expect(screen.getByRole('button', { name: 'Fold Test chat' })).toBeTruthy();
    // The operator folds the chat by hand and leaves the thread behind.
    fireEvent.click(screen.getByRole('button', { name: 'Fold Test chat' }));
    routeBox.parts = [];
    rerender(<Sidebar onHelp={vi.fn()} />);
    // Back to the same thread: the reveal is owed again, not swallowed by the last claim.
    routeBox.parts = ['t', 't1'];
    rerender(<Sidebar onHelp={vi.fn()} />);
    expect(screen.getByRole('button', { name: 'Fold Test chat' })).toBeTruthy();
  });

  it('leaves the resources view when the filter is typed into', () => {
    render(<Sidebar onHelp={vi.fn()} />);
    fireEvent.click(screen.getByRole('button', { name: 'Resources of Test chat' }));
    expect(screen.getByRole('heading', { name: 'Test chat' })).toBeTruthy();
    fireEvent.change(filter(), { target: { value: 'deep' } });
    // The filter answers across every chat; the resources view stands down.
    expect(screen.getByText('deep dive')).toBeTruthy();
    expect(screen.queryByRole('heading', { name: 'Test chat' })).toBeNull();
  });
});

describe('the search field answers the keyboard', () => {
  it('walks the results with the arrows and opens the highlighted one on Enter', () => {
    render(<Sidebar onHelp={vi.fn()} />);
    fireEvent.change(filter(), { target: { value: 'e' } });
    // Chats first, then the threads that match: Test chat, Research, first, second, deep dive.
    expect(document.getElementById('side-opt-0')!.getAttribute('aria-selected')).toBe('true');
    fireEvent.keyDown(filter(), { key: 'ArrowDown' });
    expect(filter().getAttribute('aria-activedescendant')).toBe('side-opt-1');
    fireEvent.keyDown(filter(), { key: 'ArrowUp' });
    expect(document.getElementById('side-opt-0')!.getAttribute('aria-selected')).toBe('true');
    fireEvent.keyDown(filter(), { key: 'ArrowDown' });
    fireEvent.keyDown(filter(), { key: 'Enter' });
    // The highlighted result is Research, a chat: its settings are the door in this column.
    expect(nav).toHaveBeenCalledWith('/c/c2/settings');
    expect(filter().value).toBe('');
  });

  it('opens the best visible result on Enter, and hands an empty field to the palette', () => {
    render(<Sidebar onHelp={vi.fn()} />);
    fireEvent.change(filter(), { target: { value: 'deep' } });
    fireEvent.keyDown(filter(), { key: 'Enter' });
    expect(nav).toHaveBeenCalledWith('/t/t3');
    fireEvent.change(filter(), { target: { value: 'zzz' } });
    fireEvent.keyDown(filter(), { key: 'Enter' });
    expect(paletteShow).toHaveBeenCalledWith('zzz');
  });

  it('clears on Escape', () => {
    render(<Sidebar onHelp={vi.fn()} />);
    fireEvent.change(filter(), { target: { value: 'deep' } });
    fireEvent.keyDown(filter(), { key: 'Escape' });
    expect(filter().value).toBe('');
  });

  it('carries the one new-chat control, on the head row', () => {
    render(<Sidebar onHelp={vi.fn()} />);
    const news = screen.getAllByRole('button', { name: 'New chat' });
    expect(news).toHaveLength(1);
    fireEvent.click(news[0]);
    expect(vi.mocked(startChat)).toHaveBeenCalled();
  });
});

describe('pinned threads', () => {
  const pinFirst = () => {
    const unfold = screen.queryByRole('button', { name: 'Unfold Test chat' });
    if (unfold) fireEvent.click(unfold);
    const row = screen.getByText('first').closest<HTMLElement>('.thread-row')!;
    fireEvent.click(within(row).getByRole('button', { name: 'Thread actions' }));
    fireEvent.click(screen.getByRole('button', { name: 'Pin' }));
  };

  it('pins from the thread menu and opens from the section, naming the chat', () => {
    routeBox.parts = ['t', 't1'];
    render(<Sidebar onHelp={vi.fn()} />);
    pinFirst();
    const region = screen.getByRole('region', { name: 'Pinned threads' });
    expect(within(region).getByText('first')).toBeTruthy();
    expect(within(region).getByText('Test chat')).toBeTruthy();
    // The routed thread reads as active in the section too.
    expect(within(region).getByText('first').closest('.pin-row')!.className).toContain('active');
    fireEvent.click(within(region).getByText('first').closest('button')!);
    expect(nav).toHaveBeenCalledWith('/t/t1');
  });

  it('unpins from the section and leaves nothing behind', () => {
    render(<Sidebar onHelp={vi.fn()} />);
    pinFirst();
    const region = screen.getByRole('region', { name: 'Pinned threads' });
    fireEvent.click(within(region).getByRole('button', { name: 'Unpin first' }));
    expect(screen.queryByRole('region', { name: 'Pinned threads' })).toBeNull();
    expect(localStorage.getItem('chat.pinnedThreads')).toBe('[]');
  });

  it('keeps ids only on the device and drops the ids the load no longer knows', async () => {
    prefs.set('chat.pinnedThreads', ['t1', 'gone']);
    render(<Sidebar onHelp={vi.fn()} />);
    const region = screen.getByRole('region', { name: 'Pinned threads' });
    expect(within(region).getByText('first')).toBeTruthy();
    expect(localStorage.getItem('chat.pinnedThreads')).not.toContain('first');
    await waitFor(() => expect(localStorage.getItem('chat.pinnedThreads')).toBe(JSON.stringify(['t1'])));
  });

  it('stands down while the field searches', () => {
    render(<Sidebar onHelp={vi.fn()} />);
    pinFirst();
    fireEvent.change(filter(), { target: { value: 'first' } });
    expect(screen.queryByRole('region', { name: 'Pinned threads' })).toBeNull();
    expect(screen.getByText('first')).toBeTruthy();
  });
});
