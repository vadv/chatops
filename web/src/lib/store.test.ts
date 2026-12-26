import { beforeEach, expect, it, vi } from 'vitest';
import { api } from './api';
import { notificationStatus } from './notifications';
import { store } from './store';
import { toast } from './toasts';
import type { Bootstrap, ChatMeta, ThreadMeta } from './types';

vi.mock('./notifications', () => ({ notificationStatus: vi.fn() }));
vi.mock('./toasts', () => ({ toast: vi.fn() }));
vi.mock('./router', () => ({ navigate: vi.fn() }));
vi.mock('./api', () => ({ api: { bootstrap: vi.fn() } }));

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

const chatMeta = (id: string, updated: string): ChatMeta =>
  ({ id, title: id, prompt: 'p', mode: 'plan', categories: [], created: updated, updated }) as ChatMeta;
const threadMeta = (id: string, chatId: string, updated: string): ThreadMeta =>
  ({
    id,
    chat: chatId,
    title: id,
    status: 'idle',
    created: updated,
    updated,
    digest_upto: 0,
    last_error: null,
    queue: [],
    blocks: 0,
    last_seq: 1,
  }) as ThreadMeta;
const bootstrapAnswer = (chats: ChatMeta[], threads: ThreadMeta[]) =>
  ({ providers: null, chats, threads, prompts: [], tools: [], jobs: [], docker: null, secrets: null }) as unknown as Bootstrap;

it('a load that answers late keeps what the stream brought while it was out', async () => {
  const c1 = chatMeta('c1', '2026-01-01T00:00:00.000Z');
  const t1 = threadMeta('t1', 'c1', '2026-01-01T00:00:00.000Z');
  store.state = { ...store.state, ready: true, chats: [c1], threads: { t1 }, seen: {} };
  let answer!: (b: Bootstrap) => void;
  vi.mocked(api.bootstrap).mockImplementationOnce(
    () =>
      new Promise((resolve) => {
        answer = resolve;
      }),
  );
  const pending = store.load();
  // While the request is out the stream creates a chat and a thread, and deletes t1.
  store.apply({ type: 'chat', data: chatMeta('c2', '2026-01-02T00:00:00.000Z') } as never);
  store.apply({ type: 'thread', data: threadMeta('t9', 'c2', '2026-01-02T00:00:00.000Z') } as never);
  store.apply({ type: 'thread_deleted', data: { id: 't1' } } as never);
  // The answer describes the world as of before the request: no c2, no t9, and t1 still there.
  answer(bootstrapAnswer([c1], [t1]));
  await pending;
  expect(store.state.chats.some((c) => c.id === 'c2')).toBe(true);
  expect(store.state.threads.t9?.id).toBe('t9');
  // The deletion that arrived after the request went out stands.
  expect(store.state.threads.t1).toBeUndefined();
});

it('a thread deleted before this screen ever saw it is not brought back by a late answer', async () => {
  const c1 = chatMeta('c1', '2026-01-01T00:00:00.000Z');
  const t5 = threadMeta('t5', 'c1', '2026-01-01T00:00:00.000Z');
  const t6 = threadMeta('t6', 'c1', '2026-01-01T00:00:00.000Z');
  store.state = { ...store.state, ready: false, chats: [], threads: {}, seen: {} };
  let answer!: (b: Bootstrap) => void;
  vi.mocked(api.bootstrap).mockImplementationOnce(
    () =>
      new Promise((resolve) => {
        answer = resolve;
      }),
  );
  const pending = store.load();
  // The initial snapshot still includes t5, which this browser has never seen.
  store.apply({ type: 'thread_deleted', data: { id: 't5', chat: c1.id } });
  answer(bootstrapAnswer([c1], [t5, t6]));
  await pending;
  expect(store.state.threads.t5).toBeUndefined();
  expect(store.state.threads.t6?.id).toBe('t6');
  expect(store.state.seen.t5).toBeUndefined();
  // The next load, read after the deletion, agrees with the event: nothing is remembered against it.
  vi.mocked(api.bootstrap).mockResolvedValueOnce(bootstrapAnswer([c1], [t6]));
  await store.load();
  expect(store.state.threads.t6?.id).toBe('t6');
  expect(store.state.threads.t5).toBeUndefined();
});

it('a load answered after a newer load is not written over it', async () => {
  store.state = { ...store.state, ready: true, chats: [], threads: {}, seen: {} };
  let first!: (b: Bootstrap) => void;
  let second!: (b: Bootstrap) => void;
  vi.mocked(api.bootstrap)
    .mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          first = resolve;
        }),
    )
    .mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          second = resolve;
        }),
    );
  const older = store.load();
  const newer = store.load();
  second(bootstrapAnswer([chatMeta('c2', '2026-01-02T00:00:00.000Z')], []));
  await newer;
  first(bootstrapAnswer([chatMeta('c1', '2026-01-01T00:00:00.000Z')], []));
  await older;
  expect(store.state.chats.map((c) => c.id)).toEqual(['c2']);
});
