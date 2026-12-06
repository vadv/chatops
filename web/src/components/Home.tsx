// Landing: start a conversation in one go (it becomes a chat with one thread), and
// see what the service is doing right now.

import { ArrowUp, Bot, CalendarClock, Cpu, Sparkles, Wrench } from 'lucide-react';
import { useState, type KeyboardEvent } from 'react';
import { api, messageOf } from '../lib/api';
import type { ToolPolicy } from '../lib/types';
import { compact, countdown } from '../lib/format';
import { PREF_PROMPT } from '../lib/keys';
import { usePref } from '../lib/prefs';
import { navigate } from '../lib/router';
import { allThreads, jobsByNext, runningThreads, useStoreState } from '../lib/store';
import { toast } from '../lib/toasts';
import { ThreadRow } from './Sidebar';
import { Hamburger, PolicyControl, RelTime, StatusDot, useNow } from './ui';

const IDEAS: readonly string[] = [
  'Why did p95 latency spike at 14:10? Start with what the memory already knows.',
  'Take stock of what this chat remembers and what looks stale.',
  'Draft a runbook for rotating the TLS certificate on the edge proxies.',
];

export function Home() {
  const state = useStoreState();
  const [text, setText] = useState('');
  const [preferred, setPreferred] = usePref(PREF_PROMPT, '');
  const [busy, setBusy] = useState(false);
  const now = useNow(15_000, true);
  // A new chat starts out read-only; the switch is right there to change that.
  const [policy, setPolicy] = useState<ToolPolicy>({ mode: 'plan', categories: [] });

  const prompt = state.prompts.find((p) => p.id === preferred) ?? state.prompts[0];
  const threads = allThreads(state.threads);
  const running = runningThreads(state);
  const jobs = jobsByNext(state.jobs);
  const recent = threads.filter((t) => t.status !== 'running').slice(0, 8);
  const chatTitle = (chat: string) => state.chats.find((c) => c.id === chat)?.title ?? 'chat';
  const providers = state.providers?.providers ?? [];
  // The card answers "what will a new thread be talking to", so it shows the default server
  // and not a service-wide setting that no longer exists.
  const fallback = providers.find((p) => p.name === state.providers?.default);

  async function start() {
    const message = text.trim();
    if (!message || busy) return;
    setBusy(true);
    try {
      const chat = await api.createChat({ title: message.split('\n')[0].slice(0, 48), prompt: prompt?.id ?? 'default', ...policy });
      const thread = await api.createThread(chat.id);
      await api.postMessage(thread.id, message);
      setText('');
      navigate(`/t/${thread.id}`);
    } catch (err) {
      toast(messageOf(err), 'error');
    } finally {
      setBusy(false);
    }
  }

  function keydown(e: KeyboardEvent<HTMLTextAreaElement>) {
    if (e.key === 'Enter' && !e.shiftKey && !e.nativeEvent.isComposing) {
      e.preventDefault();
      void start();
    }
  }

  return (
    <div className="home">
      <header className="topbar">
        <Hamburger />
        <div className="topbar-heading">
          <span className="page-title">Home</span>
        </div>
      </header>

      <div className="home-grid">
        <section className="home-hero">
          <div className="hero-eyebrow">
            <span className="hero-stat">
              <strong className="num">{state.chats.length}</strong> chats
            </span>
            <span className="hero-stat">
              <strong className="num">{threads.length}</strong> threads
            </span>
            <span className={`hero-stat${running.length ? ' is-running' : ''}`}>
              <strong className="num">{running.length}</strong> running
            </span>
          </div>

          <h1>
            Run it in
            <br />
            the background.
          </h1>
          <p className="hero-text">
            Start a thread, close the tab, come back to the answer. Reasoning and every tool call are on the record, and everything is a
            Markdown file you can read.
          </p>

          <div className="composer-box hero">
            <textarea
              rows={3}
              autoFocus
              value={text}
              spellCheck
              placeholder="Describe the problem. Enter to start, Shift+Enter for a new line"
              onChange={(e) => setText(e.target.value)}
              onKeyDown={keydown}
            />
            <div className="composer-bar">
              <div className="composer-left">
                <PolicyControl policy={policy} onChange={setPolicy} />
                <label className="composer-chip chip-select">
                  <Sparkles size={12} />
                  <select
                    value={prompt?.id ?? ''}
                    onChange={(e) => setPreferred(e.target.value)}
                    aria-label="System prompt for the new chat"
                  >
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

          <div className="hero-ideas">
            {IDEAS.map((idea) => (
              <button type="button" key={idea} className="idea" onClick={() => setText(idea)} data-tip={idea}>
                {idea}
              </button>
            ))}
          </div>
        </section>

        <aside className="home-side">
          <section>
            <h2 className="side-title">
              <span className={`hero-stat${running.length ? ' is-running' : ''}`}>live now</span>
              <span className="side-title-count num">{running.length}</span>
            </h2>
            {running.length ? (
              <div className="side-list">
                {running.map((t) => (
                  <ThreadRow key={t.id} thread={t} active={false} seen={state.seen} />
                ))}
              </div>
            ) : (
              <p className="side-note">Nothing is running. Turns keep going after you leave a thread.</p>
            )}
          </section>

          <section>
            <h2 className="side-title">recent</h2>
            {recent.length ? (
              <ul className="plain-list">
                {recent.map((t) => (
                  <li key={t.id}>
                    <button type="button" className="recent" onClick={() => navigate(`/t/${t.id}`)}>
                      <StatusDot status={t.status} />
                      <span className="recent-main">
                        <span className="ellipsis recent-title">{t.title || <em>untitled</em>}</span>
                        <span className="recent-chat ellipsis">{chatTitle(t.chat)}</span>
                      </span>
                      <RelTime ts={t.updated} className="recent-time" />
                    </button>
                  </li>
                ))}
              </ul>
            ) : (
              <p className="side-note">No threads yet.</p>
            )}
          </section>

          <section className="system-card">
            <h2 className="side-title">
              <Bot size={13} /> model
            </h2>
            <dl className="facts">
              <dt>default</dt>
              <dd className="ellipsis">{fallback?.name ?? 'none set'}</dd>
              <dt>endpoint</dt>
              <dd className="mono ellipsis" data-tip={fallback?.base_url}>
                {fallback?.base_url || '—'}
              </dd>
              <dt>model</dt>
              <dd className="mono ellipsis">{fallback?.model || '—'}</dd>
              <dt>context</dt>
              <dd className="num">{fallback ? `${compact(fallback.context_window)} tok` : '—'}</dd>
              <dt>providers</dt>
              <dd className="num">{providers.length}</dd>
              <dt>tools</dt>
              <dd className="num">{state.tools.length}</dd>
            </dl>
            {!fallback && <p className="inline-error">No provider is set as the default — a new thread has nothing to ask.</p>}
            <button type="button" className="btn btn-default btn-s" onClick={() => navigate('/admin/model')}>
              <Cpu size={13} /> Model
            </button>
            <button type="button" className="btn btn-ghost btn-s" onClick={() => navigate('/admin/prompts')}>
              <Wrench size={13} /> Prompts
            </button>
          </section>

          {jobs.length > 0 && (
            <section className="system-card">
              <h2 className="side-title">
                <CalendarClock size={13} /> scheduled <span className="side-title-count num">{jobs.length}</span>
              </h2>
              {jobs.slice(0, 5).map((job) => (
                <button type="button" key={job.id} className="recent" onClick={() => navigate(job.enabled ? `/t/${job.thread}` : '/jobs')}>
                  <span className={`job-light ${job.enabled ? 'on' : 'off'}`} />
                  <span className="recent-main">
                    <span className="ellipsis recent-title">{job.name}</span>
                    <span className="recent-chat ellipsis">
                      {job.schedule_text}
                      {job.thread_title ? ` · ${job.thread_title}` : ''}
                    </span>
                  </span>
                  <span className="recent-time num">{job.enabled && job.next_run ? countdown(job.next_run, now) : 'paused'}</span>
                </button>
              ))}
              <button type="button" className="btn btn-ghost btn-s" onClick={() => navigate('/jobs')}>
                All injections
              </button>
            </section>
          )}
        </aside>
      </div>
    </div>
  );
}
