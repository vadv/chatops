// Live state of one thread. The server's stream is the only writer: every connection
// starts with a snapshot, then deltas arrive. Listeners are notified at most once per
// animation frame so that fast token streams cause one render per frame, not per
// token — with a timer as a fallback, so a page that is not producing frames (a
// background tab, an occluded window) still catches up within a few dozen ms.

import { useSyncExternalStore } from 'react';
import { api, messageOf } from './api';
import { openStream } from './sse';
import { toast } from './toasts';
import type { Block, Part, PendingQuestion, Queued, ThreadMeta } from './types';

export type Connection = 'connecting' | 'live' | 'reconnecting' | 'failed';

export interface ThreadState {
  meta: ThreadMeta | null;
  /** Ascending by seq. */
  blocks: Block[];
  total: number;
  hasMore: boolean;
  connection: Connection;
  error: string | null;
  /** Rough output speed of the running model call, in tokens per second. */
  rate: number;
  /** When the running turn started, as a Unix timestamp in ms; null when idle. */
  runningSince: number | null;
  /** What a running tool has pushed so far, by the seq of its block; gone once it ends. */
  live: Record<number, string>;
}

/** Only the end of a long stream is kept while it runs: that is the part being read. */
const LIVE_TAIL = 60_000;

/** The snapshot opens every connection, and it usually lands at once; a socket that stays
 *  open without one would leave the page blank. After this grace with no snapshot and no
 *  cache, ask for the history over GET instead. */
const SNAPSHOT_GRACE = 2_000;

/** A fallback GET that has not answered within this long is not coming: the spin ends with
 *  the failure state, like any other unreachable history. */
const HISTORY_TIMEOUT = 5_000;

type Event = Record<string, unknown>;

interface Snapshot {
  meta: ThreadMeta;
  blocks: Block[];
  total: number;
  has_more: boolean;
}

const RATE_WINDOW = 2500;
const CHARS_PER_TOKEN = 3.5;

/** Strip the event envelope (`n`, `type`); what is left is the payload itself. */
function unwrap<T>(event: Event): T {
  const { n: _n, type: _type, ...rest } = event;
  return rest as T;
}

function upsert(blocks: Block[], block: Block): Block[] {
  const at = blocks.findIndex((b) => b.seq === block.seq);
  const copy = blocks.slice();
  if (at >= 0) copy[at] = block;
  else {
    const before = blocks.findIndex((b) => b.seq > block.seq);
    copy.splice(before < 0 ? blocks.length : before, 0, block);
  }
  return copy;
}

/** Fold `incoming` into `existing`; on the same seq the incoming block wins. */
/** Fold `incoming` into `existing`, both ascending by seq; on the same seq the incoming
 *  block wins. One pass, because the old reduce copied the whole list per incoming block —
 *  a sixty-block window into a thousand-block cache copied it sixty times. */
function merge(existing: Block[], incoming: Block[]): Block[] {
  if (incoming.length === 0) return existing;
  if (existing.length === 0) return incoming.slice();
  const out: Block[] = [];
  let i = 0;
  let j = 0;
  while (i < existing.length || j < incoming.length) {
    if (j < incoming.length && (i >= existing.length || existing[i].seq >= incoming[j].seq)) {
      const block = incoming[j++];
      while (i < existing.length && existing[i].seq === block.seq) i++; // the incoming wins
      out.push(block);
    } else {
      out.push(existing[i++]);
    }
  }
  return out;
}

/** True when `blocks` is one unbroken run spanning `total` blocks: nothing older is missing. */
function coversTotal(blocks: Block[], total: number): boolean {
  if (blocks.length < total) return false;
  return blocks.every((b, i) => i === 0 || b.seq === blocks[i - 1].seq + 1);
}

export class ThreadStore {
  state: ThreadState = {
    meta: null,
    blocks: [],
    total: 0,
    hasMore: false,
    connection: 'connecting',
    error: null,
    rate: 0,
    runningSince: null,
    live: {},
  };

  readonly id: string;
  private listeners = new Set<() => void>();
  private frame = 0;
  private fallback: ReturnType<typeof setTimeout> | undefined;
  private close: (() => void) | null = null;
  /** Waiting for the snapshot that opens a connection: see `scheduleHistory`. */
  private grace: ReturnType<typeof setTimeout> | undefined;
  /** Bumped per fallback request and on disconnect; a response from an older epoch is stale. */
  private historyEpoch = 0;
  private loadingOlder = false;
  private samples: Array<{ at: number; chars: number }> = [];

  constructor(id: string) {
    this.id = id;
  }

  subscribe = (fn: () => void) => {
    this.listeners.add(fn);
    if (this.listeners.size === 1) this.connect();
    return () => {
      this.listeners.delete(fn);
      if (this.listeners.size === 0) this.disconnect();
    };
  };

  getSnapshot = (): ThreadState => this.state;

  private set(patch: Partial<ThreadState>) {
    this.state = { ...this.state, ...patch };
    this.schedule();
  }

  private schedule() {
    if (this.frame) return;
    const flush = () => {
      if (!this.frame) return;
      this.frame = 0;
      clearTimeout(this.fallback);
      for (const l of this.listeners) l();
    };
    this.frame = requestAnimationFrame(flush);
    this.fallback = setTimeout(flush, 80);
  }

  private connect() {
    if (this.close) return;
    this.close = openStream(`/threads/${this.id}/stream`, {
      onEvent: (event) => this.apply(event as Event),
      // Not `live` yet: the socket being open says nothing about the transcript. Every
      // connection starts with a snapshot, and that is what makes the thread live — calling it
      // live here shows an empty thread for the moment the snapshot is still in flight.
      // A failure with no snapshot behind it stays: the socket opening is not history, and
      // clearing the error here would hide a thread whose history has not landed.
      onOpen: () => {
        if (this.state.meta) this.set({ error: null });
      },
      onFail: (message, terminal) => this.set({ connection: terminal ? 'failed' : 'reconnecting', error: message }),
    });
    this.scheduleHistory();
  }

  private disconnect() {
    clearTimeout(this.grace);
    this.grace = undefined;
    // A fallback request in flight answers to a connection that is gone.
    this.historyEpoch++;
    this.close?.();
    this.close = null;
  }

  /** The service gave a reason and the stream stopped; the operator asks again. */
  retry() {
    this.disconnect();
    this.set({ connection: 'connecting', error: null });
    this.connect();
  }

  /** The snapshot is what makes the thread live, and it usually lands at once; a socket that
   *  stays open without one would leave the page on "Opening thread…" forever. After a short
   *  grace with no snapshot and nothing cached, ask for the history over GET, so the thread
   *  shows something while the connection is still being made. */
  private scheduleHistory() {
    clearTimeout(this.grace);
    if (this.state.meta || this.state.blocks.length) return;
    this.grace = setTimeout(() => {
      this.grace = undefined;
      void this.fetchHistory();
    }, SNAPSHOT_GRACE);
  }

  private async fetchHistory() {
    // The stream already answered 404 for this thread: a GET cannot make it less gone, and
    // a history landing here would hide the 404 the operator has to see.
    if (this.state.error === 'not-found') return;
    const epoch = ++this.historyEpoch;
    // The fallback ends the spin, it does not join it: a GET that never answers is answered
    // with the failure state, and whatever lands later is stale like any other.
    let deadline: ReturnType<typeof setTimeout> | undefined;
    const stalled = new Promise<never>((_, reject) => {
      deadline = setTimeout(() => reject(new Error('the history request did not answer')), HISTORY_TIMEOUT);
    });
    try {
      const page = await Promise.race([api.thread(this.id), stalled]);
      // Stale: the snapshot itself has spoken since, the connection moved on, or the thread
      // is gone — a success here would hide the 404.
      if (epoch !== this.historyEpoch || this.state.meta || this.state.error === 'not-found') return;
      this.set({
        meta: page.meta,
        blocks: page.blocks,
        total: page.total,
        hasMore: page.has_more,
        error: null,
        // Joined while a turn was running: the service stamped when it began.
        runningSince: page.meta.status === 'running' ? Date.parse(page.meta.updated) : null,
      });
    } catch (err) {
      // The socket is open but silent and the history is unreachable: say so rather than spin
      // on "Opening thread…". The stream keeps trying; retry() opens a fresh connection.
      if (epoch !== this.historyEpoch || this.state.meta || this.state.error === 'not-found') return;
      this.set({ connection: 'failed', error: messageOf(err) });
    } finally {
      clearTimeout(deadline);
    }
  }

  /** True when the cached range connects to the window: nothing cached, nothing incoming,
   *  overlap, or the window starts right where the cache ends. */
  private joins(window: Block[]): boolean {
    const cached = this.state.blocks;
    if (cached.length === 0 || window.length === 0) return true;
    return window[0].seq <= cached[cached.length - 1].seq + 1;
  }

  apply(event: Event) {
    switch (event.type) {
      case 'snapshot': {
        const s = event as unknown as Snapshot;
        clearTimeout(this.grace);
        this.grace = undefined;
        // The window is the newest blocks. If the cached range is disjoint from it — blocks
        // arrived while the thread was away — joining would splice two ranges with a hole
        // between, and the older-page API paginates from the oldest visible seq, so nothing
        // could ever fill the hole. Drop the stale slice instead: paging down from the
        // window's first seq refills what is missing. A contiguous cache keeps its older
        // pages.
        const blocks = this.joins(s.blocks) ? merge(this.state.blocks, s.blocks) : s.blocks;
        this.set({
          meta: s.meta,
          blocks,
          total: s.total,
          // The window's has_more counts from the window, not from the cache: a joined cache
          // that already spans every block has nothing older to page in.
          hasMore: s.has_more && !coversTotal(blocks, s.total),
          connection: 'live',
          error: null,
          // Joined while a turn was running: the service stamped when it began.
          runningSince: s.meta.status === 'running' ? Date.parse(s.meta.updated) : null,
          // Output pushed before this connection is not replayed; what runs keeps pushing.
          live: {},
        });
        return;
      }
      case 'block_start':
        this.set({ blocks: upsert(this.state.blocks, unwrap<Block>(event)) });
        return;
      case 'part_start': {
        // A new part is made here: nothing on the page has it yet, and `patch` only
        // changes what is there. Through it every delta used to be dropped until the
        // block ended — nothing streamed, neither the reasoning nor the text.
        const block = this.state.blocks.find((b) => b.seq === event.seq);
        if (!block || block.kind !== 'assistant') return;
        const parts = (block.parts ?? []).slice();
        parts[event.part as number] = event.part_data as Part;
        this.set({ blocks: upsert(this.state.blocks, { ...block, parts }) });
        return;
      }
      case 'delta': {
        const text = event.text as string;
        this.sample(text.length);
        this.patch(event.seq as number, event.part as number, (part) =>
          part.t === 'tool' ? { ...part, args: part.args + text, input: null, ms: null } : { ...part, text: part.text + text },
        );
        return;
      }
      case 'part_end':
        this.patch(
          event.seq as number,
          event.part as number,
          (part) => (event.part_data as Part | undefined) ?? { ...part, ms: (event.ms as number | null) ?? null },
        );
        return;
      case 'tool_output': {
        const seq = event.seq as number;
        const soFar = this.state.live[seq] ?? '';
        this.set({ live: { ...this.state.live, [seq]: (soFar + (event.delta as string)).slice(-LIVE_TAIL) } });
        return;
      }
      case 'block_end': {
        const block = unwrap<Block>(event);
        if (this.state.live[block.seq] === undefined) {
          this.set({ blocks: upsert(this.state.blocks, block) });
          return;
        }
        const live = { ...this.state.live };
        delete live[block.seq];
        this.set({ blocks: upsert(this.state.blocks, block), live });
        return;
      }
      case 'status': {
        const meta = unwrap<ThreadMeta>(event);
        const wasRunning = this.state.meta?.status === 'running';
        this.set({
          meta,
          rate: meta.status === 'running' ? this.state.rate : 0,
          // Keep the original start while the turn goes on, however often the status is re-announced.
          runningSince: meta.status !== 'running' ? null : wasRunning ? this.state.runningSince : Date.now(),
        });
        if (meta.status !== 'running') this.samples = [];
        return;
      }
      case 'queue':
        if (this.state.meta) this.set({ meta: { ...this.state.meta, queue: event.queue as Queued[] } });
        return;
      case 'phase':
        if (this.state.meta) {
          const phase = event.phase as string;
          this.set({ meta: { ...this.state.meta, phase: phase === 'idle' ? null : phase } });
        }
        return;
      case 'resync':
        // The next connection opens with a fresh snapshot.
        this.disconnect();
        this.connect();
        return;
    }
  }

  /** Replace one part of an assistant block. */
  private patch(seq: number, index: number, fn: (part: Part) => Part) {
    const block = this.state.blocks.find((b) => b.seq === seq);
    if (!block || block.kind !== 'assistant' || !block.parts?.[index]) return;
    const parts = block.parts.slice();
    parts[index] = fn(parts[index]);
    this.set({ blocks: upsert(this.state.blocks, { ...block, parts }) });
  }

  /** Tokens per second over the last couple of seconds of streamed text. */
  private sample(chars: number) {
    const now = performance.now();
    this.samples.push({ at: now, chars });
    this.samples = this.samples.filter((s) => now - s.at <= RATE_WINDOW);
    const span = now - this.samples[0].at;
    if (span < 200) return;
    const total = this.samples.reduce((sum, s) => sum + s.chars, 0);
    this.state = { ...this.state, rate: Math.round(total / CHARS_PER_TOKEN / (span / 1000)) };
  }

  /** Page in blocks older than the oldest one on screen. */
  async loadOlder() {
    const first = this.state.blocks[0]?.seq;
    if (!first || !this.state.hasMore || this.loadingOlder) return;
    this.loadingOlder = true;
    try {
      const page = await api.blocksBefore(this.id, first);
      // The range moved while the page was in flight — a reconnect window the cache could not
      // join replaced it — and splicing this page under a window it no longer touches would
      // leave a gap no later page can fill: paging goes down from the oldest visible seq.
      if (this.state.blocks[0]?.seq !== first) return;
      this.set({ blocks: merge(this.state.blocks, page.blocks), hasMore: page.has_more });
    } catch (err) {
      toast(messageOf(err), 'error');
    } finally {
      this.loadingOlder = false;
    }
  }
}

export const threadStores = new Map<string, ThreadStore>();

export function threadStore(id: string): ThreadStore {
  let s = threadStores.get(id);
  if (!s) {
    s = new ThreadStore(id);
    threadStores.set(id, s);
  }
  return s;
}

export function useThread(id: string): ThreadState {
  const s = threadStore(id);
  return useSyncExternalStore(s.subscribe, s.getSnapshot, s.getSnapshot);
}

/** call id → result block, to show each tool call with its outcome. */
export function resultsByCall(blocks: Block[]): Map<string, Extract<Block, { kind: 'tool' }>> {
  const map = new Map<string, Extract<Block, { kind: 'tool' }>>();
  for (const b of blocks) if (b.kind === 'tool') map.set(b.call, b);
  return map;
}

/** The call that opened this pending question: a wait ends its turn, so it is the last match. */
export function pendingQuestionCall(blocks: Block[], pending: PendingQuestion | null | undefined): string | undefined {
  if (!pending) return undefined;
  for (let i = blocks.length - 1; i >= 0; i--) {
    const block = blocks[i];
    if (block.kind !== 'assistant') continue;
    const call = block.parts.find(
      (part) => part.t === 'tool' && part.name === 'wait_for_user' && (part.input as { question?: unknown })?.question === pending.question,
    );
    if (call?.t === 'tool') return call.id;
  }
  return undefined;
}
