// The page's view of a thread, as the service's stream writes it. The regression that
// matters most: a part must exist from its `part_start`, or every delta is dropped and
// nothing streams until the block ends.

import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { api } from './api';
import { openStream } from './sse';
import { ThreadStore, pendingQuestionCall, resultsByCall } from './thread';
import type { AssistantBlock, Block, ThreadMeta, ThreadPage, ToolBlock } from './types';

// No socket in a test: what the stream would say is said by hand through the handlers it saved.
vi.mock('./sse', () => ({ openStream: vi.fn(() => () => {}) }));
// No service in a test either: the history fallback and the older pages are answered by hand.
vi.mock('./api', () => ({
  api: { thread: vi.fn(), blocksBefore: vi.fn() },
  messageOf: (err: unknown) => (err instanceof Error ? err.message : String(err)),
}));

const TS = '2026-12-01T10:00:00.000Z';
const envelope = (type: string, data: object) => ({ n: 1, type, ...data });
const meta = (status = 'running') => ({
  id: 't1',
  chat: 'c1',
  title: '',
  status,
  created: TS,
  updated: TS,
  digest_upto: 0,
  last_error: null,
  queue: [],
  blocks: 0,
  last_seq: 0,
});

function storeWithAssistant() {
  const store = new ThreadStore('t1');
  store.apply({ type: 'snapshot', meta: meta(), blocks: [], total: 0, has_more: false });
  store.apply(envelope('block_start', { seq: 2, kind: 'assistant', ts: TS, complete: false, parts: [] }));
  return store;
}

const lastBlock = (store: ThreadStore) => store.getSnapshot().blocks.at(-1) as AssistantBlock;

describe('the thread stream', () => {
  it('makes a part when it starts, so that every delta lands', () => {
    const store = storeWithAssistant();
    store.apply(envelope('part_start', { seq: 2, part: 0, part_data: { t: 'thinking', text: '', ms: null } }));
    store.apply(envelope('delta', { seq: 2, part: 0, text: 'Let me ' }));
    store.apply(envelope('delta', { seq: 2, part: 0, text: 'think.' }));
    expect(lastBlock(store).parts).toEqual([{ t: 'thinking', text: 'Let me think.', ms: null }]);
  });

  it('drops a delta for a part that never started, instead of throwing', () => {
    const store = storeWithAssistant();
    expect(() => store.apply(envelope('delta', { seq: 2, part: 3, text: 'orphan' }))).not.toThrow();
    expect(lastBlock(store).parts).toEqual([]);
    // And for a block that is not on the page.
    expect(() => store.apply(envelope('delta', { seq: 99, part: 0, text: 'nowhere' }))).not.toThrow();
  });

  it('streams tool arguments and gets the parsed input and final id before the result', () => {
    const store = storeWithAssistant();
    store.apply(
      envelope('part_start', {
        seq: 2,
        part: 0,
        part_data: { t: 'tool', id: '', name: '', args: '', input: {}, ms: null },
      }),
    );
    store.apply(envelope('delta', { seq: 2, part: 0, text: '{"name":"ubu' }));
    store.apply(envelope('delta', { seq: 2, part: 0, text: 'ntu"}' }));
    const args = '{"name":"ubuntu"}';
    expect(lastBlock(store).parts[0]).toMatchObject({ t: 'tool', args, input: null });
    const part = { t: 'tool', id: 'call_1', name: 'container_exec', args, input: { name: 'ubuntu' }, ms: 20 };
    store.apply(envelope('part_end', { seq: 2, part: 0, ms: 20, part_data: part }));
    expect(lastBlock(store)).toMatchObject({ complete: false, parts: [part] });
  });

  it('stamps the duration when a part ends, and keeps the text', () => {
    const store = storeWithAssistant();
    store.apply(envelope('part_start', { seq: 2, part: 0, part_data: { t: 'text', text: '', ms: null } }));
    store.apply(envelope('delta', { seq: 2, part: 0, text: 'Hi' }));
    store.apply(envelope('part_end', { seq: 2, part: 0, ms: 420 }));
    expect(lastBlock(store).parts[0]).toEqual({ t: 'text', text: 'Hi', ms: 420 });
  });

  it('takes the whole block from block_end, as the service wrote it', () => {
    const store = storeWithAssistant();
    store.apply(envelope('delta', { seq: 2, part: 0, text: 'streamed' }));
    const final: AssistantBlock = {
      seq: 2,
      kind: 'assistant',
      ts: TS,
      model: 'm',
      complete: true,
      stop: 'stop',
      parts: [{ t: 'text', text: 'Streamed and complete.', ms: 9 }],
    };
    store.apply(envelope('block_end', final));
    expect(lastBlock(store)).toEqual(final);
  });

  it('keeps the original start while the turn goes on, however often it is re-announced', () => {
    const store = new ThreadStore('t1');
    const now = Date.now();
    store.apply({ type: 'snapshot', meta: meta('idle'), blocks: [], total: 0, has_more: false });
    store.apply(envelope('status', meta('running')));
    const started = store.getSnapshot().runningSince;
    expect(started).toBeGreaterThanOrEqual(now);
    store.apply(envelope('status', meta('running')));
    expect(store.getSnapshot().runningSince).toBe(started);
    store.apply(envelope('phase', { phase: 'compacting' }));
    expect(store.getSnapshot().meta?.phase).toBe('compacting');
    store.apply(envelope('status', meta('idle')));
    expect(store.getSnapshot().runningSince).toBeNull();
    expect(store.getSnapshot().meta?.status).toBe('idle');
  });

  it('joins while a turn runs with the start the service stamped', () => {
    const store = new ThreadStore('t1');
    store.apply({ type: 'snapshot', meta: meta('running'), blocks: [], total: 0, has_more: false });
    expect(store.getSnapshot().runningSince).toBe(Date.parse(TS));
  });

  it('pairs each tool call with its result by the call id', () => {
    const tool: ToolBlock = { seq: 3, kind: 'tool', ts: TS, call: 'call_1', name: 'n', output: 'out', complete: true };
    const blocks: Block[] = [
      { seq: 2, kind: 'assistant', ts: TS, complete: true, parts: [{ t: 'tool', id: 'call_1', name: 'n', args: '{}', input: {} }] },
      tool,
    ];
    expect(resultsByCall(blocks).get('call_1')).toBe(tool);
    expect(resultsByCall(blocks).size).toBe(1);
  });
  it('selects only the call that opened the pending question', () => {
    const asked = (seq: number, id: string): AssistantBlock => ({
      seq,
      kind: 'assistant',
      ts: TS,
      complete: true,
      parts: [{ t: 'tool', id, name: 'wait_for_user', args: '{}', input: { question: 'Continue?' } }],
    });
    const blocks = [asked(2, 'call_old'), asked(4, 'call_current')];
    const pending = { id: 'q2', question: 'Continue?', choices: [], expires: TS };
    expect(pendingQuestionCall(blocks, pending)).toBe('call_current');
    expect(pendingQuestionCall(blocks, null)).toBeUndefined();
  });

  it('asks again after the service gave a reason and stopped', () => {
    const stream = vi.mocked(openStream);
    stream.mockImplementation(() => () => {});
    const store = new ThreadStore('t1');
    const stop = store.subscribe(() => {});
    stream.mock.calls[0][1].onFail?.('thread t1: transcript header has no nonce', true);
    expect(store.getSnapshot().connection).toBe('failed');
    store.retry();
    expect(store.getSnapshot()).toMatchObject({ connection: 'connecting', error: null });
    expect(stream).toHaveBeenCalledTimes(2);
    stop();
  });
});

describe('opening a thread without a snapshot', () => {
  const range = (from: number, to: number) => Array.from({ length: to - from + 1 }, (_, i) => from + i);
  const notice = (from: number, to: number): Block[] =>
    range(from, to).map((seq) => ({ seq, kind: 'system', ts: TS, text: '', complete: true }));
  const pageOf = (blocks: Block[], total: number, hasMore: boolean): ThreadPage => ({
    meta: meta() as unknown as ThreadMeta,
    blocks,
    total,
    has_more: hasMore,
  });
  const deferred = <T>() => {
    let resolve!: (value: T) => void;
    let reject!: (reason: unknown) => void;
    const promise = new Promise<T>((res, rej) => {
      resolve = res;
      reject = rej;
    });
    return { promise, resolve, reject };
  };

  beforeEach(() => {
    vi.useFakeTimers();
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  it('falls back to the history endpoint when the snapshot is delayed', async () => {
    vi.mocked(api.thread).mockResolvedValue(pageOf(notice(1, 3), 3, false));
    const store = new ThreadStore('t1');
    const stop = store.subscribe(() => {});
    await vi.advanceTimersByTimeAsync(1_999);
    expect(api.thread).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(1);
    expect(api.thread).toHaveBeenCalledWith('t1');
    const s = store.getSnapshot();
    expect(s.blocks).toEqual(notice(1, 3));
    expect(s.meta).not.toBeNull();
    // The history is on screen while the connection is still being made — not failed.
    expect(s.connection).not.toBe('failed');
    stop();
  });

  it('cancels the fallback when the snapshot arrives first', async () => {
    const store = new ThreadStore('t1');
    const stop = store.subscribe(() => {});
    await vi.advanceTimersByTimeAsync(1_000);
    store.apply({ type: 'snapshot', meta: meta(), blocks: notice(1, 2), total: 2, has_more: false });
    await vi.advanceTimersByTimeAsync(5_000);
    expect(api.thread).not.toHaveBeenCalled();
    expect(store.getSnapshot().blocks).toEqual(notice(1, 2));
    stop();
  });

  it('discards a history response that lands after the snapshot', async () => {
    const pending = deferred<ThreadPage>();
    vi.mocked(api.thread).mockReturnValue(pending.promise);
    const store = new ThreadStore('t1');
    const stop = store.subscribe(() => {});
    await vi.advanceTimersByTimeAsync(2_000); // the grace fires; the GET is in flight
    store.apply({ type: 'snapshot', meta: meta('idle'), blocks: notice(5, 6), total: 6, has_more: false });
    pending.resolve(pageOf(notice(1, 3), 3, false));
    await vi.advanceTimersByTimeAsync(0);
    expect(store.getSnapshot().blocks.map((b) => b.seq)).toEqual([5, 6]);
    stop();
  });

  it('discards a history response that lands after the connection closed', async () => {
    const pending = deferred<ThreadPage>();
    vi.mocked(api.thread).mockReturnValue(pending.promise);
    const store = new ThreadStore('t1');
    const stop = store.subscribe(() => {});
    await vi.advanceTimersByTimeAsync(2_000);
    stop(); // unsubscribe: the connection is gone, a response that follows is stale
    pending.resolve(pageOf(notice(1, 3), 3, false));
    await vi.advanceTimersByTimeAsync(0);
    expect(store.getSnapshot().blocks).toEqual([]);
    // Coming back opens a fresh connection and asks again.
    const stop2 = store.subscribe(() => {});
    await vi.advanceTimersByTimeAsync(2_000);
    expect(api.thread).toHaveBeenCalledTimes(2);
    stop2();
  });

  it('shows a failure when the history endpoint also fails', async () => {
    vi.mocked(api.thread).mockRejectedValue(new Error('thread t1: database is locked'));
    const stream = vi.mocked(openStream);
    const store = new ThreadStore('t1');
    const stop = store.subscribe(() => {});
    await vi.advanceTimersByTimeAsync(2_000);
    expect(store.getSnapshot().connection).toBe('failed');
    expect(store.getSnapshot().error).toBe('thread t1: database is locked');
    store.retry();
    expect(store.getSnapshot()).toMatchObject({ connection: 'connecting', error: null });
    expect(stream).toHaveBeenCalledTimes(2);
    stop();
  });

  it('treats a valid empty history as the thread instead of a wait', async () => {
    vi.mocked(api.thread).mockResolvedValue(pageOf([], 0, false));
    const store = new ThreadStore('t1');
    const stop = store.subscribe(() => {});
    await vi.advanceTimersByTimeAsync(2_000);
    const s = store.getSnapshot();
    expect(s.meta).not.toBeNull();
    expect(s.blocks).toEqual([]);
    expect(s.error).toBeNull();
    // A GET is not the socket: the connection stays whatever the stream left it.
    expect(s.connection).not.toBe('live');
    stop();
  });

  it('does not ask for history after the stream answered not-found', async () => {
    vi.mocked(api.thread).mockResolvedValue(pageOf(notice(1, 3), 3, false));
    const stream = vi.mocked(openStream);
    const store = new ThreadStore('t1');
    const stop = store.subscribe(() => {});
    stream.mock.calls[0][1].onFail?.('not-found');
    await vi.advanceTimersByTimeAsync(2_000);
    expect(api.thread).not.toHaveBeenCalled();
    expect(store.getSnapshot().error).toBe('not-found');
    stop();
  });

  it('lets a not-found answer stand over a history request in flight', async () => {
    const pending = deferred<ThreadPage>();
    vi.mocked(api.thread).mockReturnValue(pending.promise);
    const stream = vi.mocked(openStream);
    const store = new ThreadStore('t1');
    const stop = store.subscribe(() => {});
    await vi.advanceTimersByTimeAsync(2_000);
    stream.mock.calls[0][1].onFail?.('not-found');
    pending.resolve(pageOf(notice(1, 3), 3, false));
    await vi.advanceTimersByTimeAsync(0);
    const s = store.getSnapshot();
    expect(s.blocks).toEqual([]);
    expect(s.error).toBe('not-found');
    stop();
  });

  it('ends the spin when the fallback never answers', async () => {
    const pending = deferred<ThreadPage>();
    vi.mocked(api.thread).mockReturnValue(pending.promise);
    const store = new ThreadStore('t1');
    const stop = store.subscribe(() => {});
    await vi.advanceTimersByTimeAsync(2_000);
    await vi.advanceTimersByTimeAsync(5_000);
    const s = store.getSnapshot();
    expect(s.connection).toBe('failed');
    expect(s.error).toBe('the history request did not answer');
    stop();
  });

  it('keeps a failure on screen when the socket opens with no history behind it', () => {
    const stream = vi.mocked(openStream);
    const store = new ThreadStore('t1');
    const stop = store.subscribe(() => {});
    stream.mock.calls[0][1].onFail?.('The stream never answered');
    expect(store.getSnapshot().error).toBe('The stream never answered');
    stream.mock.calls[0][1].onOpen?.();
    expect(store.getSnapshot().error).toBe('The stream never answered');
    stop();
  });

  it('replaces a stale slice when the new window is disjoint from the cache', async () => {
    const store = new ThreadStore('t1');
    // Cached from an earlier visit: the window, plus older pages beneath it.
    store.apply({ type: 'snapshot', meta: meta(), blocks: notice(61, 120), total: 120, has_more: true });
    vi.mocked(api.blocksBefore).mockResolvedValue({ blocks: notice(1, 60), has_more: false });
    await store.loadOlder();
    expect(store.getSnapshot().blocks.map((b) => b.seq)).toEqual(range(1, 120));
    // Away, a hundred more blocks arrived: the window is now past everything cached.
    store.apply({ type: 'snapshot', meta: meta(), blocks: notice(161, 220), total: 220, has_more: true });
    const s = store.getSnapshot();
    // Never join disjoint ranges: the stale slice is gone, the window stands on its own.
    expect(s.blocks.map((b) => b.seq)).toEqual(range(161, 220));
    expect(s.hasMore).toBe(true);
    // Paging down from the window's first seq refills what is missing.
    vi.mocked(api.blocksBefore).mockResolvedValue({ blocks: notice(101, 160), has_more: true });
    await store.loadOlder();
    expect(api.blocksBefore).toHaveBeenLastCalledWith('t1', 161);
    expect(store.getSnapshot().blocks.map((b) => b.seq)).toEqual(range(101, 220));
  });

  it('keeps contiguous older pages when the window joins the cache', async () => {
    const store = new ThreadStore('t1');
    store.apply({ type: 'snapshot', meta: meta(), blocks: notice(61, 120), total: 120, has_more: true });
    vi.mocked(api.blocksBefore).mockResolvedValue({ blocks: notice(1, 60), has_more: false });
    await store.loadOlder();
    // Reconnect: the window shifted up, but it still touches the cache.
    store.apply({ type: 'snapshot', meta: meta(), blocks: notice(111, 170), total: 170, has_more: true });
    const s = store.getSnapshot();
    expect(s.blocks.map((b) => b.seq)).toEqual(range(1, 170));
    // The joined run spans every block now: has_more counted from the window, and there is
    // nothing older left to page in.
    expect(s.hasMore).toBe(false);
  });

  it('keeps paging open when the joined window still leaves the total short', () => {
    const store = new ThreadStore('t1');
    store.apply({ type: 'snapshot', meta: meta(), blocks: notice(61, 120), total: 200, has_more: true });
    store.apply({ type: 'snapshot', meta: meta(), blocks: notice(1, 60), total: 200, has_more: true });
    const s = store.getSnapshot();
    expect(s.blocks.map((b) => b.seq)).toEqual(range(1, 120));
    expect(s.hasMore).toBe(true);
  });

  it('discards an older page whose range was replaced while in flight', async () => {
    const store = new ThreadStore('t1');
    store.apply({ type: 'snapshot', meta: meta(), blocks: notice(61, 120), total: 120, has_more: true });
    const pending = deferred<{ blocks: Block[]; has_more: boolean }>();
    vi.mocked(api.blocksBefore).mockReturnValue(pending.promise);
    const older = store.loadOlder();
    // A reconnect window the cache could not join replaced the range while the page was out.
    store.apply({ type: 'snapshot', meta: meta(), blocks: notice(201, 260), total: 260, has_more: true });
    pending.resolve({ blocks: notice(1, 60), has_more: true });
    await older;
    expect(store.getSnapshot().blocks.map((b) => b.seq)).toEqual(range(201, 260));
  });

  it('folds the window into the cache by seq, the window winning a tie', () => {
    const assistant = (seq: number, text: string): AssistantBlock => ({
      seq,
      kind: 'assistant',
      ts: TS,
      complete: true,
      parts: [{ t: 'text', text, ms: null }],
    });
    const store = new ThreadStore('t1');
    store.apply({
      type: 'snapshot',
      meta: meta(),
      blocks: [assistant(5, 'old'), assistant(9, 'keep')],
      total: 9,
      has_more: false,
    });
    store.apply({
      type: 'snapshot',
      meta: meta(),
      blocks: [assistant(5, 'new'), assistant(10, 'extra')],
      total: 10,
      has_more: false,
    });
    const s = store.getSnapshot();
    expect(s.blocks.map((b) => b.seq)).toEqual([5, 9, 10]);
    expect(s.blocks[0]).toEqual(assistant(5, 'new'));
  });
});
