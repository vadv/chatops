// The settings sheet is an overlay, not a page that replaces the screen: a sheet opened from a
// thread keeps that thread mounted under it — scroll and stream included — and Back from the
// sheet returns to the thread without meeting the sheet again.
import { render, screen, waitFor } from '@testing-library/react';
import type { ReactNode } from 'react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import App from './App';
import { navigate } from './lib/router';

vi.mock('./lib/api', () => ({
  ApiError: class ApiError extends Error {
    status = 0;
  },
  key: { set: vi.fn(), get: () => 'k' },
}));
vi.mock('./lib/actions', () => ({ toggleChatMode: vi.fn() }));
vi.mock('./lib/favicon', () => ({ faviconActivity: vi.fn() }));
vi.mock('./lib/sse', () => ({ openStream: vi.fn(() => () => {}) }));
vi.mock('./lib/shell', () => ({
  closeDrawer: vi.fn(),
  dragSidebar: vi.fn(),
  narrow: () => false,
  sidebarWidthNow: () => 0,
  toggleSidebar: vi.fn(),
  useSidebar: () => ({ open: false, width: 0, drawer: false }),
}));
vi.mock('./lib/store', () => {
  const state = {
    chats: [{ id: 'c1', title: 'Test chat', prompt: 'p1', mode: 'plan', categories: [], created: '', updated: '' }],
    threads: { t1: { id: 't1', chat: 'c1', title: 't1' } },
    prompts: [],
    seen: {},
    tools: [],
    jobs: {},
  };
  return {
    useStoreState: () => state,
    store: { state, load: vi.fn(async () => {}), apply: vi.fn(), streamUp: vi.fn(), streamDown: vi.fn() },
    lastActiveThread: () => 't1',
    runningThreads: () => [],
  };
});
vi.mock('./components/admin/Admin', () => ({ Admin: () => <div data-testid="admin" /> }));
vi.mock('./components/ChatSettings', () => ({
  ChatSettings: ({ id }: { id: string }) => <div data-testid={`chat-settings-${id}`} />,
}));
vi.mock('./components/Home', () => ({ Home: () => <div data-testid="home" /> }));
vi.mock('./components/injections/JobsPage', () => ({ JobsPage: () => <div data-testid="jobs" /> }));
vi.mock('./components/KeyGate', () => ({ KeyGate: () => <div data-testid="key-gate" /> }));
vi.mock('./components/Palette', () => ({ Palette: () => <div data-testid="palette" />, palette: { toggle: vi.fn() } }));
vi.mock('./components/ShortcutsDialog', () => ({ ShortcutsDialog: () => <div data-testid="shortcuts" /> }));
vi.mock('./components/Sidebar', () => ({ Sidebar: () => <div data-testid="sidebar" /> }));
vi.mock('./components/Toasts', () => ({ Toasts: () => <div data-testid="toasts" /> }));
vi.mock('./components/ThreadView', () => ({
  ThreadView: ({ id }: { id: string }) => <div data-testid={`thread-view-${id}`} />,
}));
vi.mock('./components/shell/TabBar', () => ({ TabBar: () => <div data-testid="tabbar" /> }));
vi.mock('./components/ui', () => ({
  ConfirmHost: () => null,
  Empty: ({ children }: { children?: ReactNode }) => <div>{children}</div>,
  Spinner: () => null,
  TextPromptHost: () => null,
  Tooltips: () => null,
}));

beforeEach(() => {
  history.replaceState(null, '', '/');
});

describe('the settings sheet over a thread', () => {
  it('keeps the thread mounted under a sheet opened from it, and Back returns to it', async () => {
    history.replaceState(null, '', '/t/t1');
    render(<App />);
    await screen.findByTestId('thread-view-t1');
    // What the sheet's entry does: a push that remembers where it was opened from.
    navigate('/c/c1/settings');
    await screen.findByTestId('chat-settings-c1');
    // The thread is still under the sheet, and a thread's screen has no tab bar.
    expect(screen.getByTestId('thread-view-t1')).toBeTruthy();
    expect(screen.queryByTestId('tabbar')).toBeNull();
    const threadNode = screen.getByTestId('thread-view-t1');
    history.back();
    await waitFor(() => expect(location.pathname).toBe('/t/t1'));
    await waitFor(() => expect(screen.queryByTestId('chat-settings-c1')).toBeNull());
    // The same thread element — never unmounted, so its scroll and its stream survived.
    expect(screen.getByTestId('thread-view-t1')).toBe(threadNode);
  });

  it('a sheet opened directly stands alone, as it always has', async () => {
    history.replaceState(null, '', '/c/c1/settings');
    render(<App />);
    await screen.findByTestId('chat-settings-c1');
    expect(screen.queryByTestId('thread-view-t1')).toBeNull();
    expect(screen.getByTestId('tabbar')).toBeTruthy();
  });
});
