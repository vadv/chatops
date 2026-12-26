// Service-wide state: chats, threads, prompts, providers. Loaded once from /bootstrap,
// then kept current by the /events stream. Entities are replaced immutably so that
// memoized components only re-render when their own data changes.

import { useSyncExternalStore } from 'react';
import { api } from './api';
import type { Stream } from './fresh';
import { notificationStatus } from './notifications';
import { navigate } from './router';
import { loadSeen, saveSeen, type Seen } from './signals';
import { threadStores } from './thread';
import { toast } from './toasts';
import type { BusEvent, ChatMeta, EngineStatus, Job, PromptMeta, SecretsStatus, ProviderConfig, ThreadMeta, ToolCategory } from './types';

export interface State {
  ready: boolean;
  providers: ProviderConfig | null;
  chats: ChatMeta[];
  threads: Record<string, ThreadMeta>;
  /** The last event of each thread this browser has seen; what came after is unread. */
  seen: Seen;
  prompts: PromptMeta[];
  /** Every tool the service has, by category. What a chat gets is its own policy. */
  tools: ToolCategory[];
  /** Scheduled injections by id. */
  jobs: Record<string, Job>;
  /** Bumped whenever a chat's memory changes, so open views refetch. */
  memoryVersion: Record<string, number>;
  /** Bumped whenever something happens to a chat's containers. */
  containersVersion: Record<string, number>;
  /** Whether the Docker Engine answers, from the last load. */
  engine: EngineStatus | null;
  /** Whether secrets work in this service, from the last load. */
  secrets: SecretsStatus | null;
  /** Bumped whenever a chat's secrets change. */
  secretsVersion: Record<string, number>;
  /** Changes when the service's shared secrets do. */
  sharedSecretsVersion: number;
  /** The event stream's state and the age of the last full read: how much the screen is worth. */
  stream: Stream;
}

type Dated = { updated: string };
const byNewest = (a: Dated, b: Dated) => b.updated.localeCompare(a.updated);

/** A turn that ended while its thread was not on screen is worth a word. */
async function announceFinished(prev: ThreadMeta | undefined, next: ThreadMeta) {
  if (!prev || prev.status !== 'running' || next.status === 'running') return;
  if (next.status === 'closed' || location.pathname === `/t/${next.id}`) return;
  // Web Push is the one completion signal for a subscribed browser. Keeping the toast too
  // made the same finished turn arrive twice, once from SSE and once from the push service.
  try {
    if ((await notificationStatus()).subscribed) return;
  } catch {
    // If the worker cannot answer, the in-app signal is the safe fallback.
  }
  const name = next.title || 'Untitled thread';
  const open = { label: 'Open', run: () => navigate(`/t/${next.id}`) };
  if (next.waiting_for_user) toast(`“${name}” asks: ${next.waiting_for_user.question}`, 'ok', open);
  else if (next.last_error) toast(`“${name}” stopped with an error: ${next.last_error}`, 'error', open);
  else toast(`“${name}” finished`, 'ok', open);
}

class Store {
  state: State = {
    ready: false,
    providers: null,
    chats: [],
    threads: {},
    prompts: [],
    seen: loadSeen(),
    tools: [],
    jobs: {},
    memoryVersion: {},
    containersVersion: {},
    engine: null,
    secrets: null,
    secretsVersion: {},
    sharedSecretsVersion: 0,
    stream: { up: false, changedAt: Date.now(), readAt: 0 },
  };

  /** Only the newest bootstrap can publish, and it must not revive a deleted thread. */
  private deletedDuringLoad?: Set<string>;

  private listeners = new Set<() => void>();

  subscribe = (fn: () => void) => {
    this.listeners.add(fn);
    return () => {
      this.listeners.delete(fn);
    };
  };

  getSnapshot = (): State => this.state;

  private set(patch: Partial<State>) {
    this.state = { ...this.state, ...patch };
    for (const l of this.listeners) l();
  }

  async load() {
    const deleted = new Set<string>();
    this.deletedDuringLoad = deleted;
    // What the stream has touched since the request went out. The answer describes the world
    // as of before the request: anything that differs from these is an event, and newer.
    const beforeThreads = this.state.threads;
    const beforeChats = this.state.chats;
    let b;
    try {
      b = await api.bootstrap();
      if (this.deletedDuringLoad !== deleted) return;
    } finally {
      if (this.deletedDuringLoad === deleted) this.deletedDuringLoad = undefined;
    }
    const threads: Record<string, ThreadMeta> = {};
    for (const t of b.threads) {
      if (deleted.has(t.id)) continue;
      const live = this.state.threads[t.id];
      if (live === beforeThreads[t.id])
        threads[t.id] = t; // untouched by events: the snapshot speaks
      else if (live) threads[t.id] = live; // an event touched it in flight: the event is newer
      // else an event deleted it after the request went out: the deletion stands
    }
    // A thread the snapshot never saw but the stream brought in while the request was out
    // stays; one merely still on screen from before is the snapshot's to drop.
    for (const [id, t] of Object.entries(this.state.threads)) if (!(id in threads) && t !== beforeThreads[id]) threads[id] = t;
    const chats: ChatMeta[] = [];
    for (const c of b.chats) {
      const live = this.state.chats.find((x) => x.id === c.id);
      const before = beforeChats.find((x) => x.id === c.id);
      if (live === before) chats.push(c);
      else if (live) chats.push(live);
      // else deleted after the request went out: stays deleted
    }
    for (const c of this.state.chats) if (!chats.some((x) => x.id === c.id) && c !== beforeChats.find((x) => x.id === c.id)) chats.push(c);
    // A thread met for the first time is read up to its last event: history is not unread.
    const seen = { ...this.state.seen };
    if (!this.state.ready) for (const t of Object.values(threads)) if (!(t.id in seen)) seen[t.id] = t.last_seq;
    this.set({
      ready: true,
      providers: b.providers,
      chats: chats.sort(byNewest),
      threads,
      seen,
      prompts: b.prompts,
      tools: b.tools,
      jobs: Object.fromEntries(b.jobs.map((j) => [j.id, j])),
      engine: b.docker,
      secrets: b.secrets,
      stream: { ...this.state.stream, readAt: Date.now() },
    });
  }

  /** A chat this browser just created: on screen at once, with or without the stream. An
   *  event newer than the answer is the truth and is never overwritten by it. */
  upsertChat(chat: ChatMeta) {
    const prev = this.state.chats.find((c) => c.id === chat.id);
    if (prev && prev.updated > chat.updated) return;
    this.set({ chats: [chat, ...this.state.chats.filter((c) => c.id !== chat.id)].sort(byNewest) });
  }

  /** A thread this browser just created: on screen at once, with or without the stream. */
  upsertThread(thread: ThreadMeta) {
    const prev = this.state.threads[thread.id];
    if (prev && prev.updated > thread.updated) return;
    this.set({ threads: { ...this.state.threads, [thread.id]: thread } });
  }

  /** The event stream is a separate connection from every request: it can be down while the rest
   *  of the app still answers, and then every list on screen is a snapshot of some earlier minute.
   *  That is worth saying, not hiding behind a spinner. */
  streamUp() {
    if (this.state.stream.up) return;
    this.set({ stream: { ...this.state.stream, up: true, changedAt: Date.now() } });
  }

  streamDown() {
    if (!this.state.stream.up) return;
    this.set({ stream: { ...this.state.stream, up: false, changedAt: Date.now() } });
  }

  /** The operator is looking at the thread: everything it holds so far is read. */
  markSeen(id: string, seq: number) {
    if (seq <= (this.state.seen[id] ?? 0)) return;
    this.setSeen({ ...this.state.seen, [id]: seq });
  }

  private setSeen(seen: Seen) {
    saveSeen(seen);
    this.set({ seen });
  }

  apply(event: BusEvent) {
    const s = this.state;
    switch (event.type) {
      case 'chat': {
        const chat = event.data as ChatMeta;
        this.set({ chats: [chat, ...s.chats.filter((c) => c.id !== chat.id)].sort(byNewest) });
        break;
      }
      case 'chat_deleted': {
        const id = (event.data as { id: string }).id;
        if (!s.chats.some((c) => c.id === id)) break;
        const threads = Object.fromEntries(Object.entries(s.threads).filter(([, t]) => t.chat !== id));
        this.set({ chats: s.chats.filter((c) => c.id !== id), threads });
        break;
      }
      case 'thread': {
        const next = event.data as ThreadMeta;
        void announceFinished(s.threads[next.id], next);
        this.set({ threads: { ...s.threads, [next.id]: next } });
        break;
      }
      case 'thread_deleted': {
        const { id } = event.data as { id: string };
        this.deletedDuringLoad?.add(id);
        threadStores.delete(id);
        if (!s.threads[id] && !(id in s.seen)) break;
        const threads = { ...s.threads };
        delete threads[id];
        const seen = { ...s.seen };
        delete seen[id];
        // `setSeen` writes only `seen`, so the threads it just lost would stay on screen until
        // the next full read: the panel that lists them keeps showing a thread that is gone.
        this.set({ threads });
        this.setSeen(seen);
        break;
      }
      case 'job': {
        const job = event.data as Job;
        this.set({ jobs: { ...s.jobs, [job.id]: job } });
        break;
      }
      case 'job_deleted': {
        const { id } = event.data as { id: string };
        if (!s.jobs[id]) break;
        const jobs = { ...s.jobs };
        delete jobs[id];
        this.set({ jobs });
        break;
      }
      case 'providers':
        this.set({ providers: event.data as ProviderConfig });
        break;
      case 'prompts':
        api
          .prompts()
          .then((r) => this.set({ prompts: r.prompts }))
          .catch(() => {});
        break;
      case 'memory': {
        const chat = (event.data as { chat: string }).chat;
        this.set({ memoryVersion: { ...s.memoryVersion, [chat]: (s.memoryVersion[chat] ?? 0) + 1 } });
        break;
      }
      case 'containers': {
        // Every start, stop and exit of any chat's container; a view refetches its own.
        const chat = (event.data as { chat?: string }).chat;
        if (chat) this.set({ containersVersion: { ...s.containersVersion, [chat]: (s.containersVersion[chat] ?? 0) + 1 } });
        break;
      }
      case 'secrets': {
        const chat = (event.data as { chat: string | null }).chat;
        if (chat) {
          this.set({ secretsVersion: { ...s.secretsVersion, [chat]: (s.secretsVersion[chat] ?? 0) + 1 } });
        } else {
          // A shared secret changed: every chat sees secrets anew.
          const seen = { ...s.secretsVersion };
          for (const c of s.chats) seen[c.id] = (seen[c.id] ?? 0) + 1;
          this.set({ secretsVersion: seen, sharedSecretsVersion: s.sharedSecretsVersion + 1 });
        }
        break;
      }
      case 'resync':
        this.load().catch(() => {});
        break;
    }
  }
}

export const store = new Store();

export function useStoreState(): State {
  return useSyncExternalStore(store.subscribe, store.getSnapshot, store.getSnapshot);
}

export function threadsOf(state: State, chatId: string): ThreadMeta[] {
  return Object.values(state.threads)
    .filter((t) => t.chat === chatId)
    .sort(byNewest);
}

/**
 * The thread a chat opens on: the one the operator was last in, closed ones aside. A chat is a
 * folder of sessions, so opening it should not mean choosing. Null when the chat has none.
 */
export function lastActiveThread(state: State, chatId: string): string | null {
  const open = threadsOf(state, chatId).filter((t) => t.status !== 'closed');
  return (open[0] ?? threadsOf(state, chatId)[0])?.id ?? null;
}

export function allThreads(threads: State['threads']): ThreadMeta[] {
  return Object.values(threads).sort(byNewest);
}

export function jobsForThread(jobs: State['jobs'], thread: string): Job[] {
  return Object.values(jobs)
    .filter((j) => j.thread === thread)
    .sort(byNewest);
}

/** Every injection, the one due first at the top; paused ones at the end. */
export function jobsByNext(jobs: State['jobs']): Job[] {
  return Object.values(jobs).sort((a, b) => {
    const pa = !a.enabled || !a.next_run;
    const pb = !b.enabled || !b.next_run;
    return pa !== pb ? Number(pa) - Number(pb) : (a.next_run ?? '').localeCompare(b.next_run ?? '');
  });
}

export function runningThreads(state: State): ThreadMeta[] {
  return Object.values(state.threads).filter((t) => t.status === 'running');
}
