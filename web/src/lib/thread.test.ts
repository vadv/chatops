// The page's view of a thread, as the service's stream writes it. The regression that
// matters most: a part must exist from its `part_start`, or every delta is dropped and
// nothing streams until the block ends.

import { describe, expect, it, vi } from 'vitest';
import { openStream } from './sse';
import { ThreadStore, pendingQuestionCall, resultsByCall } from './thread';
import type { AssistantBlock, Block, ToolBlock } from './types';

// No socket in a test: what the stream would say is said by hand through the handlers it saved.
vi.mock('./sse', () => ({ openStream: vi.fn(() => () => {}) }));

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

  it('sends a tool delta to the arguments, not to a text field', () => {
    const store = storeWithAssistant();
    store.apply(
      envelope('part_start', {
        seq: 2,
        part: 0,
        part_data: { t: 'tool', id: 'call_1', name: 'container_exec', args: '', input: null, ms: null },
      }),
    );
    store.apply(envelope('delta', { seq: 2, part: 0, text: '{"name":"ubu' }));
    store.apply(envelope('delta', { seq: 2, part: 0, text: 'ntu"}' }));
    expect(lastBlock(store).parts[0]).toMatchObject({ t: 'tool', args: '{"name":"ubuntu"}' });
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
