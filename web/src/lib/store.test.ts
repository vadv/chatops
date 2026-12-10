import { beforeEach, expect, it, vi } from 'vitest';
import { notificationStatus } from './notifications';
import { store } from './store';
import { toast } from './toasts';
import type { ThreadMeta } from './types';

vi.mock('./notifications', () => ({ notificationStatus: vi.fn() }));
vi.mock('./toasts', () => ({ toast: vi.fn() }));
vi.mock('./router', () => ({ navigate: vi.fn() }));

// The service's events as the page's store takes them.
beforeEach(() => {
  store.state = { ...store.state, chats: [], threads: {}, secretsVersion: {}, sharedSecretsVersion: 0 };
  vi.mocked(notificationStatus).mockResolvedValue({ supported: true, permission: 'granted', subscribed: false });
  vi.mocked(toast).mockClear();
});

it("a changed secret of one chat is that chat's news", () => {
  store.apply({ type: 'secrets', data: { chat: 'c1' } } as never);
  expect(store.state.secretsVersion.c1).toBe(1);
  expect(store.state.secretsVersion.c2).toBeUndefined();
});

it("a changed shared secret is every chat's news", () => {
  store.state = { ...store.state, chats: [{ id: 'c1' } as never, { id: 'c2' } as never] };
  store.apply({ type: 'secrets', data: { chat: null, shared: true } } as never);
  expect(store.state.secretsVersion).toEqual({ c1: 1, c2: 1 });
  expect(store.state.sharedSecretsVersion).toBe(1);
});

const finished = (waiting: string | null = null) => {
  const previous = { id: 't1', chat: 'c1', title: 'Deploy', status: 'running' } as ThreadMeta;
  store.state = { ...store.state, threads: { t1: previous } };
  store.apply({
    type: 'thread',
    data: {
      ...previous,
      status: 'idle',
      waiting_for_user: waiting ? { id: 'q1', question: waiting, choices: [], expires: '2099-01-01T00:00:00.000Z' } : null,
      last_error: null,
    },
  });
};

it('a subscribed browser gets the push, not a duplicate toast', async () => {
  vi.mocked(notificationStatus).mockResolvedValue({ supported: true, permission: 'granted', subscribed: true });
  finished();
  await new Promise((resolve) => setTimeout(resolve, 0));
  expect(toast).not.toHaveBeenCalled();
});

it('without a push subscription, an explicit question becomes the toast', async () => {
  finished('Which environment?');
  await vi.waitFor(() => expect(toast).toHaveBeenCalledWith('“Deploy” asks: Which environment?', 'ok', expect.anything()));
});

it('a thread is seen up to its last event, never back, and forgotten once deleted', () => {
  store.state = {
    ...store.state,
    seen: {},
    threads: {
      t1: { id: 't1', chat: 'c1', title: 'T', status: 'idle' } as ThreadMeta,
      t2: { id: 't2', chat: 'c1', title: 'U', status: 'idle' } as ThreadMeta,
    },
  };
  store.markSeen('t1', 12);
  expect(store.state.seen.t1).toBe(12);
  expect(localStorage.getItem('chat.seen')).toBe('{"t1":12}');
  store.markSeen('t1', 5);
  expect(store.state.seen.t1).toBe(12);
  store.apply({ type: 'thread_deleted', data: { id: 't1' } } as never);
  expect(store.state.seen.t1).toBeUndefined();
  expect(localStorage.getItem('chat.seen')).toBe('{}');
  // The event changed two things and has to write both: `setSeen` writes only `seen`, and a
  // thread left in `state.threads` stays on every panel that lists them until the next full read.
  expect(store.state.threads.t1).toBeUndefined();
  expect(store.state.threads.t2?.id).toBe('t2');
});

it('a stream still down keeps the moment it first dropped', () => {
  // The age shown to the operator is how long the screen has been behind the service, so the clock
  // starts at the failure — not at every retry that failed too.
  store.state = { ...store.state, stream: { up: true, changedAt: 1, readAt: 9 } };
  store.streamDown();
  const droppedAt = store.state.stream.changedAt;
  store.streamDown();
  expect(store.state.stream).toEqual({ up: false, changedAt: droppedAt, readAt: 9 });
  store.streamUp();
  expect(store.state.stream.up).toBe(true);
});
