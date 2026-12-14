// The duty screen (§9.1). Not a landing: the heading, the paragraph and the prompt examples are
// gone, and what is left is the composer and the six things an operator reads first.

import { ArrowUp, Bot, Boxes, CalendarClock, Clock, Play, Sparkles } from 'lucide-react';
import { useState, type KeyboardEvent, type ReactNode } from 'react';
import { useAxis } from '../lib/axes';
import { api, messageOf } from '../lib/api';
import { cx } from '../lib/cx';
import { compact, countdown } from '../lib/format';
import { useNow } from './ui';
import { PREF_PROMPT } from '../lib/keys';
import { usePref } from '../lib/prefs';
import { navigate } from '../lib/router';
import { providerHealth } from '../lib/signals';
import { allThreads, jobsByNext, store, useStoreState } from '../lib/store';
import { toast } from '../lib/toasts';
import type { ChatMeta, Container, ToolPolicy } from '../lib/types';
import { Attention } from './rail/Attention';
import { ThreadRow } from './Sidebar';
import { Hamburger, PolicyControl } from './ui';

/** A section with nothing in it. One grey line, not an empty box. */
function Nothing({ text }: { text: string }) {
  return <p className="now-empty">{text}</p>;
}

function Section({
  label,
  icon,
  count,
  rows,
  action,
}: {
  label: string;
  icon: ReactNode;
  count?: number;
  rows: ReactNode;
  action?: ReactNode;
}) {
  return (
    <section className="now-sec">
      <h2 className="now-head">
        {icon}
        {label}
        {count !== undefined && <span className="now-count num">{count}</span>}
        {action}
      </h2>
      {rows}
    </section>
  );
}

/** One container and the chat that owns it — the service answers per chat and does not say. */
type Hand = Container & { chat: string };

/**
 * The running containers across every chat, asked for only when the page says so. There is no
 * global endpoint, so showing the overview fans out once per chat — which is exactly why it is not
 * fetched on load: a reader arrives to read, not to poll the engine.
 */
function Containers({ chats }: { chats: ChatMeta[] }) {
  const [shown, setShown] = useState(false);
  const [hands, setHands] = useState<Hand[] | null>(null);
  const [busy, setBusy] = useState(false);

  function load() {
    setShown(true);
    setBusy(true);
    void Promise.all(
      chats.map((c) =>
        api
          .containers(c.id)
          .then((r) => r.containers)
          .catch(() => []),
      ),
    )
      .then((all) => {
        setHands(all.flatMap((list, i) => list.filter((c) => c.state === 'running').map((c) => ({ ...c, chat: chats[i].title }))));
      })
      .finally(() => setBusy(false));
  }

  return (
    <Section
      label="Containers"
      icon={<Boxes size={12} />}
      count={hands ? hands.length : undefined}
      rows={
        !shown ? (
          <Nothing text="Ask to see what is running." />
        ) : busy && !hands ? (
          <Nothing text="Asking the engine…" />
        ) : hands && hands.length ? (
          <div className="now-list">
            {hands.map((c) => (
              <div className="now-row" key={c.id}>
                <span className="now-name ellipsis">{c.name}</span>
                <span className="now-where ellipsis">{c.chat}</span>
                <span className="now-state num ellipsis">{c.status}</span>
              </div>
            ))}
          </div>
        ) : (
          <Nothing text="Nothing is running. A container starts with the agent's first command." />
        )
      }
      action={
        <button type="button" className="now-ask" onClick={load} disabled={busy}>
          {shown ? 'Refresh' : 'Show'}
        </button>
      }
    />
  );
}

export function Home() {
  const state = useStoreState();
  const [text, setText] = useState('');
  const [preferred, setPreferred] = usePref(PREF_PROMPT, '');
  const [busy, setBusy] = useState(false);
  // A new chat starts out read-only; the switch is right there to change that.
  const [policy, setPolicy] = useState<ToolPolicy>({ mode: 'plan', categories: [] });

  const prompt = state.prompts.find((p) => p.id === preferred) ?? state.prompts[0];
  const now = useNow(15_000, true);
  // §5 puts the same two sections in the rail. Where the rail is pinned they are on the screen
  // already, and a reader should not read one list twice.
  const wide = useAxis('wide');
  const threads = allThreads(state.threads);
  const jobs = jobsByNext(state.jobs);
  const recent = threads.filter((t) => t.status !== 'running').slice(0, 6);
  const chatTitle = (chat: string) => state.chats.find((c) => c.id === chat)?.title ?? 'chat';
  const providers = state.providers?.providers ?? [];
  // What an operator resumes: the threads mid-turn. The rail carries the same list when it is
  // pinned; on a narrow screen it renders under the composer instead.
  const running = threads.filter((t) => t.status === 'running');

  async function start() {
    const message = text.trim();
    if (!message || busy) return;
    setBusy(true);
    try {
      const chat = await api.createChat({
        title: message.split('\n')[0].slice(0, 48),
        prompt: prompt?.id ?? 'default',
        ...policy,
      });
      // On screen at once, without waiting for the stream: a down SSE must not hide the chat.
      store.upsertChat(chat);
      const thread = await api.createThread(chat.id);
      store.upsertThread(thread);
      await api.postMessage(thread.id, message);
      setText('');
      navigate(`/t/${thread.id}`);
    } catch (err) {
      toast(messageOf(err), 'error');
    } finally {
      setBusy(false);
    }
  }

  function keydown(ev: KeyboardEvent<HTMLTextAreaElement>) {
    if (ev.key === 'Enter' && !ev.shiftKey) {
      ev.preventDefault();
      void start();
    }
  }

  return (
    <div className="home">
      <header className="topbar">
        <Hamburger />
        <div className="topbar-heading">
          <span className="page-title">Workspace</span>
        </div>
      </header>

      <div className="home-grid">
        <div className="composer-box hero">
          <textarea
            rows={2}
            autoFocus
            value={text}
            spellCheck
            placeholder="New task…"
            aria-label="New task"
            onChange={(e) => setText(e.target.value)}
            onKeyDown={keydown}
          />
          <div className="composer-bar">
            <div className="composer-left">
              <PolicyControl policy={policy} onChange={setPolicy} />
              <label className="composer-chip chip-select">
                <Sparkles size={12} />
                <select value={prompt?.id ?? ''} onChange={(e) => setPreferred(e.target.value)} aria-label="System prompt for the new chat">
                  {state.prompts.map((p) => (
                    <option key={p.id} value={p.id}>
                      {p.title}
                    </option>
                  ))}
                </select>
              </label>
            </div>
            <div className="composer-right">
              <span className="composer-hints">
                <kbd>↵</kbd> start
              </span>
              <button type="button" className="send" disabled={busy || !text.trim()} onClick={() => void start()} aria-label="Start">
                <ArrowUp size={17} strokeWidth={2.4} />
              </button>
            </div>
          </div>
        </div>

        {/* Drawn by the rail's own component: an operator reads the same two lists in the same
            order in both places, and two implementations of one list is two to keep in step. */}
        {!wide && <Attention state={state} />}

        {/* The rail's running section, for the screen without the rail: one tap back into a
            thread that is still working. */}
        {!wide && running.length > 0 && (
          <Section
            label="Resume"
            icon={<Play size={12} />}
            count={running.length}
            rows={
              <div className="now-list">
                {running.map((t) => (
                  <ThreadRow key={t.id} thread={t} active={false} seen={state.seen} />
                ))}
              </div>
            }
          />
        )}

        <Section
          label="Recent"
          icon={<Clock size={12} />}
          rows={
            recent.length ? (
              <div className="now-list">
                {/* The wrapper carries the key and the subtitle: two threads of one name are told
                    apart by the chat underneath. ThreadRow keeps its own shape. */}
                {recent.map((t) => (
                  <div className="now-item" key={t.id}>
                    <ThreadRow thread={t} active={false} seen={state.seen} />
                    <span className="now-sub ellipsis">{chatTitle(t.chat)}</span>
                  </div>
                ))}
              </div>
            ) : (
              <Nothing text="No threads yet." />
            )
          }
        />

        <Section
          label="Soon"
          icon={<CalendarClock size={12} />}
          count={jobs.length}
          rows={
            jobs.length ? (
              <div className="now-list">
                {jobs.slice(0, 5).map((job) => (
                  <button
                    type="button"
                    key={job.id}
                    className="now-row"
                    onClick={() => navigate(job.enabled ? `/t/${job.thread}` : '/jobs')}
                  >
                    <span className={`job-light ${job.enabled ? 'on' : 'off'}`} />
                    <span className="now-name ellipsis">{job.name}</span>
                    <span className="now-where ellipsis">
                      {chatTitle(job.chat)}
                      {job.thread_title ? ` › ${job.thread_title}` : ''}
                    </span>
                    <span className="now-state num">{job.enabled && job.next_run ? countdown(job.next_run, now) : 'paused'}</span>
                  </button>
                ))}
              </div>
            ) : (
              <Nothing text="Nothing is scheduled." />
            )
          }
        />

        <Section
          label="Models"
          icon={<Bot size={12} />}
          count={providers.length}
          rows={
            providers.length ? (
              <div className="now-list">
                {providers.map((p) => {
                  const health = providerHealth(Object.values(state.threads), p.name);
                  const isDefault = p.name === state.providers?.default;
                  return (
                    <button type="button" key={p.name} className="now-row" onClick={() => navigate('/admin/model')}>
                      <span className={isDefault ? 'now-star' : 'now-star off'} aria-hidden>
                        ★
                      </span>
                      <span className="now-name ellipsis">{p.name}</span>
                      <span className="now-where mono ellipsis">{p.model || '—'}</span>
                      <span className="now-state num">{p.context_window ? `${compact(p.context_window)}` : '—'}</span>
                      <span
                        className={cx('now-health', health?.kind ?? 'unknown')}
                        data-tip={health?.code ?? health?.kind ?? 'never asked'}
                      />
                    </button>
                  );
                })}
              </div>
            ) : (
              <Nothing text="No provider is set — a new thread has nothing to ask." />
            )
          }
        />

        <Containers chats={state.chats} />
      </div>
    </div>
  );
}
