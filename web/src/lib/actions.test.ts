// What the user can do to chats and threads. The one that was once broken: a delete
// that asked nothing and did nothing. It must ask first, and delete only on a yes.

import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

const confirm = vi.hoisted(() => vi.fn());
vi.mock('./confirm', () => ({ confirm }));

const { deleteChat, deleteThread, startChat, startThread, toggleChatMode, copyLink, pointThreadAt } = await import('./actions');
import { store } from './store';
import type { ChatMeta, ThreadMeta } from './types';

const chat: ChatMeta = {
  id: 'c1',
  title: 'Ops',
  prompt: 'default',
  mode: 'act',
  categories: [],
  created: '2026-12-01T10:00:00.000Z',
  updated: '2026-12-01T10:00:00.000Z',
};
const thread: ThreadMeta = {
  id: 't1',
  chat: 'c1',
  title: 'paging',
  status: 'idle',
  created: chat.created,
  updated: chat.updated,
  digest_upto: 0,
  last_error: null,
  queue: [],
  blocks: 1,
  last_seq: 1,
};

function service(...routes: Array<[method: string, path: string, status?: number]>) {
  const fetcher = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
    const method = init?.method ?? 'GET';
    const url = String(input);
    for (const [m, path, status] of routes) if (method === m && url === `/api${path}`) return new Response(null, { status: status ?? 204 });
    throw new Error(`unexpected ${method} ${url}`);
  });
  vi.stubGlobal('fetch', fetcher);
  return fetcher;
}

beforeEach(() => localStorage.setItem('chat.key', 'k'));
afterEach(() => {
  vi.unstubAllGlobals();
  localStorage.clear();
  window.history.replaceState(null, '', '/');
});

describe('deleting', () => {
  it('asks first, and deletes the chat only on a yes', async () => {
    const fetcher = service(['DELETE', '/chats/c1']);
    confirm.mockResolvedValueOnce(false);
    await deleteChat(chat);
    expect(confirm).toHaveBeenCalledWith(expect.stringContaining('Ops'), 'Delete');
    expect(fetcher).not.toHaveBeenCalled();

    confirm.mockResolvedValueOnce(true);
    await deleteChat(chat);
    expect(fetcher).toHaveBeenCalledTimes(1);
    expect(fetcher.mock.calls[0][1]?.method).toBe('DELETE');
  });

  it('deletes a thread the same way, and only on a yes', async () => {
    const fetcher = service(['DELETE', '/threads/t1']);
    confirm.mockResolvedValueOnce(false);
    await deleteThread(thread);
    expect(fetcher).not.toHaveBeenCalled();
    confirm.mockResolvedValueOnce(true);
    await deleteThread(thread);
    expect(fetcher.mock.calls[0][0]).toBe('/api/threads/t1');
  });

  it('leaves the page of what it deleted', async () => {
    service(['DELETE', '/chats/c1'], ['DELETE', '/threads/t1']);
    confirm.mockResolvedValue(true);
    window.history.replaceState(null, '', '/c/c1');
    await deleteChat(chat);
    expect(location.pathname).toBe('/');
    window.history.replaceState(null, '', '/t/t1');
    await deleteThread(thread);
    expect(location.pathname).toBe('/');
  });

  it('keeps the page when the service refuses', async () => {
    vi.stubGlobal(
      'fetch',
      vi.fn(async () => new Response(JSON.stringify({ error: { message: 'no such chat' } }), { status: 404 })),
    );
    confirm.mockResolvedValue(true);
    window.history.replaceState(null, '', '/c/c1');
    await expect(deleteChat(chat)).resolves.toBeUndefined();
    expect(location.pathname).toBe('/c/c1');
  });
});

it('toggles plan and act through the service', async () => {
  const fetcher = service(['PATCH', '/chats/c1']);
  await toggleChatMode(chat);
  expect(JSON.parse(String(fetcher.mock.calls[0][1]?.body))).toEqual({ mode: 'plan' });
  await toggleChatMode({ ...chat, mode: 'plan' });
  expect(JSON.parse(String(fetcher.mock.calls[1][1]?.body))).toEqual({ mode: 'act' });
});

describe('pointing a thread at a server', () => {
  it('sends the thread the server the operator picked', async () => {
    const fetcher = service(['PATCH', '/threads/t1']);
    await pointThreadAt('t1', 'qwen4');
    expect(fetcher).toHaveBeenCalledTimes(1);
    expect(fetcher.mock.calls[0][0]).toBe('/api/threads/t1');
    expect(JSON.parse(String(fetcher.mock.calls[0][1]?.body))).toEqual({ provider: 'qwen4' });
  });

  it('refuses to clear a thread down to no server', async () => {
    const fetcher = service();
    await pointThreadAt('t1', null);
    expect(fetcher).not.toHaveBeenCalled();
  });

  it('rethrows a refusal so the composer puts its chip back', async () => {
    vi.stubGlobal(
      'fetch',
      vi.fn(async () => new Response(JSON.stringify({ error: { message: 'no such provider' } }), { status: 400 })),
    );
    await expect(pointThreadAt('t1', 'ghost')).rejects.toThrow();
  });
});

// Renaming is inline now (ui/InlineRename.test.tsx covers the field's contract);
// no window.prompt to stub anymore.

it('copies a link to the thread', async () => {
  const write = vi.fn().mockResolvedValue(undefined);
  Object.assign(navigator, { clipboard: { writeText: write } });
  await copyLink('t1');
  expect(write).toHaveBeenCalledWith(`${location.origin}/t/t1`);
});

describe('starting', () => {
  it('puts a started thread on screen at once, without waiting for the stream', async () => {
    const created = { ...thread, id: 't9', chat: 'c9' };
    vi.stubGlobal(
      'fetch',
      vi.fn(async (input: RequestInfo | URL) => {
        const url = String(input);
        if (url === '/api/chats/c9/threads') return new Response(JSON.stringify(created));
        throw new Error(`unexpected ${url}`);
      }),
    );
    await startThread('c9');
    expect(store.state.threads.t9?.id).toBe('t9');
    expect(store.state.threads.t9?.chat).toBe('c9');
  });

  it('puts a started chat and its first thread on screen at once', async () => {
    const newChat = { ...chat, id: 'c9' };
    const newThread = { ...thread, id: 't9', chat: 'c9' };
    vi.stubGlobal(
      'fetch',
      vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
        const url = String(input);
        if (init?.method === 'POST' && url === '/api/chats') return new Response(JSON.stringify(newChat));
        if (init?.method === 'POST' && url === '/api/chats/c9/threads') return new Response(JSON.stringify(newThread));
        throw new Error(`unexpected ${init?.method ?? 'GET'} ${url}`);
      }),
    );
    await startChat();
    expect(store.state.chats.some((c) => c.id === 'c9')).toBe(true);
    expect(store.state.threads.t9?.id).toBe('t9');
  });
});
