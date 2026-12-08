// One thread: a timeline of everything that happened, the composer, and in the header
// the instruments that say what is going on. The transcript follows the server's
// event stream; closing the page loses nothing, since a stream can always be reopened.

import {
  Archive,
  Brain,
  CalendarClock,
  Check,
  Download,
  FolderOpen,
  Info,
  Layers,
  Link as LinkIcon,
  Pencil,
  Plus,
  RotateCcw,
  Sparkles,
  Square,
  Trash2,
  TriangleAlert,
  User,
  Wrench,
  Zap,
  ZapOff,
} from 'lucide-react';
import { lazy, Suspense, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { copyLink, deleteThread, exportThread, retryThread, startThread, toggleThreadClosed } from '../lib/actions';
import { api, messageOf } from '../lib/api';
import { cx } from '../lib/cx';
import { isTyping } from '../lib/dom';
import { leavesUpward, stickAfter } from '../lib/follow';
import { clock, fullStamp } from '../lib/format';
import { PREF_THINKING } from '../lib/keys';
import { usePref } from '../lib/prefs';
import { navigate } from '../lib/router';
import { jobsForThread, store, useStoreState } from '../lib/store';
import { pendingQuestionCall, resultsByCall, threadStore, useThread } from '../lib/thread';
import { toast } from '../lib/toasts';
import type { AssistantBlock, Block } from '../lib/types';
import { Markdown } from './Markdown';
import { Documents, openDocuments } from './hands/Documents';
import { ShellButton } from './hands/ShellButton';
import { useDockShortcut } from '../lib/terminals';
import { Injections, openInjections } from './injections/Injections';
import { AssistantStep } from './thread/AssistantStep';
import { Attachment } from './thread/Attachment';
import { Composer, putInComposer } from './thread/Composer';
import { QueueCard } from './thread/QueueCard';

import { EmptyThread } from './thread/EmptyThread';
import { DigestChip, StatusInstrument } from './thread/Instruments';
import { PendingQuestionCard } from './thread/PendingQuestion';
import { Button, Empty, Hamburger, InlineRename, Menu, Modal, PolicyControl, Spinner, policyOf } from './ui';

const RETRYABLE = new Set(['error', 'stopped', 'interrupted']);

const NOTICE_ICON: Record<string, ReactNode> = {
  error: <TriangleAlert size={11} />,
  compaction: <Layers size={11} />,
  stopped: <Square size={10} />,
  interrupted: <ZapOff size={11} />,
  // A turn cut short for a message is not the same truth as a restart cutting it.
  cut: <Zap size={11} />,
};

/** One line of the timeline: a time, a mark on the rail, and what happened. */
function Row({
  ts,
  kind,
  mark,
  icon,
  live,
  children,
}: {
  ts: string;
  kind: Block['kind'] | 'work' | 'injection';
  mark?: string;
  icon: ReactNode;
  live?: boolean;
  children: ReactNode;
}) {
  return (
    <li className={cx('tl-row', live && 'is-live')} data-kind={kind}>
      <span className="tl-time" data-tip={fullStamp(ts)}>
        {clock(ts)}
      </span>
      <span className={cx('tl-mark', mark)}>{icon}</span>
      <div className="tl-body">{children}</div>
    </li>
  );
}

/** The mark of an assistant step says what kind of step it is. */
function stepMark(block: AssistantBlock): { mark: string; icon: ReactNode } {
  const first = block.parts[0];
  if (first?.t === 'thinking') return { mark: 'thinking', icon: <Brain size={12} /> };
  if (first?.t === 'tool') return { mark: 'tool', icon: <Wrench size={11} /> };
  return { mark: '', icon: <Sparkles size={12} /> };
}

function DigestDialog({ open, id, onClose }: { open: boolean; id: string; onClose: () => void }) {
  const [text, setText] = useState<string | null>(null);

  useEffect(() => {
    if (!open) return;
    setText(null);
    api.digest(id).then(
      (d) => setText(d.text),
      (err) => setText(`Could not load the digest: ${messageOf(err)}`),
    );
  }, [open, id]);

  return (
    <Modal open={open} title="Thread digest" onClose={onClose} wide>
      <p className="digest-note">
        A rolling summary of the turns that no longer fit in the context window. The model sees it in their place; the full transcript stays
        on disk.
      </p>
      <div className="digest-text">{text === null ? <Spinner /> : text.trim() ? <Markdown text={text} /> : 'The digest is empty.'}</div>
    </Modal>
  );
}

// The terminal dock carries xterm; it is loaded when a thread page shows it, not before.
const TerminalDock = lazy(() => import('./hands/TerminalDock').then((m) => ({ default: m.TerminalDock })));

export function ThreadView({ id }: { id: string }) {
  const state = useThread(id);
  const global = useStoreState();
  const [showThinking, setShowThinking] = usePref(PREF_THINKING, true);
  const results = useMemo(() => resultsByCall(state.blocks), [state.blocks]);
  const jobs = useMemo(() => jobsForThread(global.jobs, id), [global.jobs, id]);
  useDockShortcut(state.meta?.chat);
  const meta = state.meta;
  const chat = meta ? global.chats.find((c) => c.id === meta.chat) : undefined;
  const running = meta?.status === 'running';
  const closed = meta?.status === 'closed';
  const queue = meta?.queue ?? [];
  const last = state.blocks[state.blocks.length - 1];
  const streaming = last !== undefined && !last.complete && (last.kind === 'assistant' || last.kind === 'tool');
  const retryable = !running && last?.kind === 'system' && last.code !== undefined && RETRYABLE.has(last.code);
  // The cached-token count of the previous model call, by seq: a step whose count is lower
  // than the one before it lost part of the prefix cache, and the reader should see that.
  const prevUsage = useMemo(() => {
    const map = new Map<number, { input: number; cached: number } | undefined>();
    let previous: { input: number; cached: number } | undefined;
    for (const b of state.blocks) {
      if (b.kind !== 'assistant' || b.usage?.cached == null || b.usage.input == null) continue;
      map.set(b.seq, previous);
      previous = { input: b.usage.input, cached: b.usage.cached };
    }
    return map;
  }, [state.blocks]);

  // Looking at the thread is reading it: while the tab is visible, everything it holds is seen.
  const seq = meta?.last_seq ?? 0;
  useEffect(() => {
    const mark = () => {
      if (document.visibilityState === 'visible') store.markSeen(id, seq);
    };
    mark();
    document.addEventListener('visibilitychange', mark);
    return () => document.removeEventListener('visibilitychange', mark);
  }, [id, seq]);

  // Whether the finished turn's reasoning stays open. Latched ONCE, at the turn's
  // end, from where the reader then was — never from the scroll position afterwards:
  // a reasoning block that opens or folds because the reader scrolled moves the very
  // text under their eyes (this was the "a tick up throws me to the start" bug).
  const [keepOpen, setKeepOpen] = useState(false);
  const wasRunning = useRef(false);

  const [editing, setEditing] = useState(false);
  /** The reader is away from the bottom while the stream goes on. */
  const [jump, setJump] = useState(false);
  const [digest, setDigest] = useState(false);
  const scroller = useRef<HTMLDivElement>(null);
  const stick = useRef(true);
  // True while a scroll is the page following the stream, rather than the reader moving.
  const programmatic = useRef(false);
  // Where the view was after the last scroll event: which way it is going.
  const lastTop = useRef(0);

  // The row the reader is looking at, and where it sat: the anchor that survives any
  // content under them changing size.
  const anchor = useRef<{ row: Element; top: number } | null>(null);
  const rememberAnchor = useCallback(() => {
    const el = scroller.current;
    const box = el?.firstElementChild;
    if (!el || !box) return;
    const base = el.getBoundingClientRect().top;
    for (const row of Array.from(box.children)) {
      const r = row.getBoundingClientRect();
      if (r.bottom > base) {
        anchor.current = { row, top: r.top };
        return;
      }
    }
    anchor.current = null;
  }, []);
  const follow = useCallback(() => {
    const el = scroller.current;
    if (!el) return;
    programmatic.current = true;
    el.scrollTop = el.scrollHeight;
    requestAnimationFrame(() => {
      programmatic.current = false;
    });
  }, []);

  const letGo = useCallback(() => {
    if (!stick.current) return;
    stick.current = false;
    setJump(true);
  }, []);

  // Follow the stream while the reader is at the bottom.
  useLayoutEffect(() => {
    if (stick.current) follow();
  }, [state.blocks, queue.length, follow]);

  const bare = state.blocks.length === 0;
  // Content that changes size after it is drawn (fonts swapping in, code block headers,
  // images and lazy chunks landing) must not shove the view around: the bottom stays the
  // bottom while the reader follows, and the row under their eyes stays put while they read.
  useEffect(() => {
    const el = scroller.current;
    const box = el?.firstElementChild;
    if (!el || !box || typeof ResizeObserver === 'undefined') return;
    const observer = new ResizeObserver(() => {
      if (stick.current) {
        follow();
        return;
      }
      const a = anchor.current;
      if (a?.row.isConnected) {
        const shift = a.row.getBoundingClientRect().top - a.top;
        if (shift !== 0) el.scrollTop += shift;
        rememberAnchor();
      }
    });
    observer.observe(box);
    return () => observer.disconnect();
  }, [bare, follow, rememberAnchor]);

  // Let go at the first sign of the reader leaving — a wheel tick up, a finger dragging
  // down, a key, a hand on the scrollbar — before the next piece of the stream can pull
  // the view back. The scroll event alone cannot tell: a trackpad moves the view in steps
  // far smaller than any distance worth a threshold.
  useEffect(() => {
    const el = scroller.current;
    if (!el) return;
    const onWheel = (e: WheelEvent) => {
      // Ctrl with the wheel is a zoom, not a scroll.
      if (e.deltaY < 0 && !e.ctrlKey) letGo();
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.metaKey || e.ctrlKey || e.altKey || isTyping(e)) return;
      if (leavesUpward(e.key)) letGo();
    };
    let finger = 0;
    const onTouchStart = (e: TouchEvent) => {
      finger = e.touches[0]?.clientY ?? 0;
    };
    const onTouchMove = (e: TouchEvent) => {
      const y = e.touches[0]?.clientY ?? finger;
      // A finger dragging down moves the text down: the reader is going up.
      if (y > finger) letGo();
      finger = y;
    };
    const onPointer = (e: PointerEvent) => {
      // The scrollbar is the strip right of the content.
      if (e.clientX - el.getBoundingClientRect().left >= el.clientWidth) letGo();
    };
    el.addEventListener('wheel', onWheel, { passive: true });
    el.addEventListener('touchstart', onTouchStart, { passive: true });
    el.addEventListener('touchmove', onTouchMove, { passive: true });
    el.addEventListener('pointerdown', onPointer);
    window.addEventListener('keydown', onKey);
    return () => {
      el.removeEventListener('wheel', onWheel);
      el.removeEventListener('touchstart', onTouchStart);
      el.removeEventListener('touchmove', onTouchMove);
      el.removeEventListener('pointerdown', onPointer);
      window.removeEventListener('keydown', onKey);
    };
  }, [letGo]);

  // The turn ended: if the reader is away up in the reasoning, do not fold it under them.
  useEffect(() => {
    if (running) {
      wasRunning.current = true;
      return;
    }
    if (wasRunning.current) {
      wasRunning.current = false;
      setKeepOpen(!stick.current);
    }
  }, [running]);

  // Back at the bottom and following again: the finished turn may fold now — the fold
  // cannot throw the reader anywhere, they are at the end already.
  useEffect(() => {
    if (!running && !jump && keepOpen) setKeepOpen(false);
  }, [running, jump, keepOpen]);

  function onScroll() {
    const el = scroller.current;
    if (!el) return;
    const top = el.scrollTop;
    const down = top >= lastTop.current;
    lastTop.current = top;
    const near = el.scrollHeight - top - el.clientHeight < 80;
    stick.current = stickAfter(stick.current, near, down, programmatic.current);
    setJump(!stick.current);
    rememberAnchor();
  }

  function toBottom() {
    stick.current = true;
    setJump(false);
    follow();
  }

  async function loadOlder() {
    const el = scroller.current;
    const before = el?.scrollHeight ?? 0;
    stick.current = false;
    await threadStore(id).loadOlder();
    requestAnimationFrame(() => {
      if (el) el.scrollTop += el.scrollHeight - before;
    });
  }

  if (state.error === 'not-found') {
    return (
      <div className="center-page">
        <Empty icon={null} title="This thread is gone" action={<Button onClick={() => navigate('/')}>Back home</Button>} />
      </div>
    );
  }

  // The blocks of the turn in play: what came after the message that started it.
  // Reasoning older than that is history — folded unless the reader opened it by hand.
  const turnStart = (() => {
    for (let i = state.blocks.length - 1; i >= 0; i--) {
      if (state.blocks[i].kind === 'user') return state.blocks[i].seq;
    }
    return 0;
  })();
  const waitingCall = pendingQuestionCall(state.blocks, meta?.waiting_for_user);

  const older = state.total > state.blocks.length ? state.total - state.blocks.length : 0;
  const empty = state.blocks.length === 0 && queue.length === 0;

  return (
    <div className="thread">
      <header className="topbar">
        <Hamburger />
        <div className="topbar-heading">
          <div className="crumbs">
            <button type="button" className="crumb" onClick={() => navigate(chat ? `/c/${chat.id}` : '/')}>
              {chat?.title ?? 'chat'}
            </button>
            {meta && meta.digest_upto > 0 && <DigestChip upto={meta.digest_upto} onOpen={() => setDigest(true)} />}
          </div>
          {editing ? (
            <InlineRename
              initial={meta?.title ?? ''}
              label="Thread title"
              className="title-input"
              onSave={(title) => api.patchThread(id, { title }).catch((err) => toast(messageOf(err), 'error'))}
              onDone={() => setEditing(false)}
            />
          ) : (
            <button type="button" className="page-title" data-tip="Rename" onClick={() => setEditing(true)}>
              <span className="ellipsis">{meta?.title || <em>untitled</em>}</span>
              <Pencil size={13} className="title-edit" />
            </button>
          )}
        </div>
        <div className="topbar-tools">
          {/* Left: what is going on and what the model may do. Middle: the one creation
              action, then this chat's instruments. Right: everything else in one menu. */}
          <StatusInstrument
            running={running}
            closed={closed}
            waiting={Boolean(meta?.waiting_for_user)}
            phase={meta?.phase}
            since={state.runningSince}
            rate={state.rate}
          />
          {meta && chat && (
            <PolicyControl
              policy={policyOf(chat)}
              onChange={(next) => api.patchChat(chat.id, next).catch((err) => toast(messageOf(err), 'error'))}
            />
          )}
          <span className="tb-sep" />
          {meta && (
            <Button
              size="s"
              variant="primary"
              aria-label="New thread"
              icon={<Plus size={14} />}
              data-tip="A fresh session of this chat — the old one keeps running"
              onClick={() => void startThread(meta.chat)}
            >
              <span className="tb-label">New thread</span>
            </Button>
          )}
          <Button
            size="s"
            variant="ghost"
            icon={<FolderOpen size={15} />}
            aria-label="Files"
            data-tip="Files, secrets and containers of this chat"
            onClick={() => openDocuments('files')}
          >
            <span className="tb-label">Files</span>
          </Button>
          {meta && <ShellButton chat={meta.chat} />}
          <Button
            size="s"
            variant="ghost"
            icon={<CalendarClock size={14} />}
            aria-label="Injections"
            data-tip="Scheduled injections of this thread"
            onClick={() => openInjections()}
          >
            <span className="tb-label">Injections</span>
            {jobs.length > 0 && <span className="num tb-count">{jobs.length}</span>}
          </Button>
          <span className="tb-sep" />
          {meta && (
            <Menu label="Thread actions" panelClassName="thread-menu">
              {/* The thread's own lifecycle lives here, not as a row of equal buttons. */}
              <button type="button" className="menu-item" onClick={() => void toggleThreadClosed(meta)}>
                {closed ? <RotateCcw size={14} /> : <Archive size={14} />}
                {closed ? 'Reopen thread' : 'Close thread'}
              </button>
              <button
                type="button"
                role="menuitemcheckbox"
                aria-checked={showThinking}
                className="menu-item"
                onClick={() => setShowThinking(!showThinking)}
              >
                <span className="opt-mark">{showThinking && <Check size={12} />}</span>
                Show reasoning while thinking
              </button>
              <div className="menu-sep" />
              <button type="button" className="menu-item" onClick={() => void copyLink(id)}>
                <LinkIcon size={14} /> Copy link
              </button>
              <button type="button" className="menu-item" onClick={() => void exportThread(id, meta.title ?? '')}>
                <Download size={14} /> Export Markdown
              </button>
              <div className="menu-sep" />
              <button type="button" className="menu-item danger" onClick={() => void deleteThread(meta)}>
                <Trash2 size={14} /> Delete thread
              </button>
            </Menu>
          )}
        </div>
      </header>

      <div className="thread-body">
        <div className="thread-main">
          {state.connection === 'reconnecting' && (
            <div className="banner" role="status">
              <Spinner /> Connection lost — reconnecting…
            </div>
          )}

          <div className="scroller" ref={scroller} onScroll={onScroll}>
            {empty && state.connection !== 'live' ? (
              <div className="thread-wait" role="status">
                <Spinner /> <span className="shimmer">Opening thread…</span>
              </div>
            ) : empty && !running ? (
              <EmptyThread onPick={(text) => putInComposer(id, text)} />
            ) : (
              <ol className="timeline">
                {(older > 0 || state.hasMore) && (
                  <li className="tl-more">
                    <button type="button" className="btn btn-default btn-s" onClick={() => void loadOlder()}>
                      Load older messages{older > 0 ? ` (${older} more)` : ''}
                    </button>
                  </li>
                )}

                {state.blocks.map((b) => {
                  switch (b.kind) {
                    case 'user':
                      if (b.job) {
                        // A message that came from an injection, not from a person.
                        return (
                          <Row key={b.seq} ts={b.ts} kind="injection" mark="injection" icon={<CalendarClock size={11} />}>
                            <div className="injection">
                              <div className="injection-head">
                                <CalendarClock size={12} /> {b.job_kind === 'script' ? 'script' : 'injection'} · {b.job_name}
                                <button type="button" onClick={() => openInjections()}>
                                  schedule
                                </button>
                              </div>
                              <div className="injection-text">{b.text}</div>
                            </div>
                          </Row>
                        );
                      }
                      return (
                        <Row key={b.seq} ts={b.ts} kind="user" icon={<User size={11} />}>
                          <div className="user-msg">
                            <Markdown text={b.text} />
                            {b.attachments && b.attachments.length > 0 && (
                              <div className="msg-attachments">
                                {b.attachments.map((path) => (
                                  <Attachment key={path} chat={state.meta?.chat ?? ''} path={path} />
                                ))}
                              </div>
                            )}
                          </div>
                        </Row>
                      );
                    case 'system':
                      return (
                        <Row key={b.seq} ts={b.ts} kind="system" mark={b.code} icon={NOTICE_ICON[b.code ?? ''] ?? <Info size={11} />}>
                          <div className={cx('notice', b.code)}>
                            {NOTICE_ICON[b.code ?? '']}
                            <span>{b.text}</span>
                          </div>
                        </Row>
                      );
                    case 'assistant':
                      return (
                        <Row key={b.seq} ts={b.ts} kind="assistant" live={!b.complete} {...stepMark(b)}>
                          <AssistantStep
                            block={b}
                            prev={prevUsage.get(b.seq)}
                            results={results}
                            showThinking={showThinking}
                            liveOutput={state.live}
                            chat={state.meta?.chat}
                            waitingCall={waitingCall}
                            // Only the turn in play: the reader scrolling never reopens
                            // the reasoning of older turns, and a finished turn folds by the
                            // latched decision above, not by where the reader scrolls now.
                            turnLive={b.seq > turnStart && (running || keepOpen)}
                            turnRunning={running}
                          />
                        </Row>
                      );
                    case 'tool':
                      return null; // shown inside the card of the call it answers
                  }
                })}

                {running && !streaming && (
                  <Row ts={last?.ts ?? ''} kind="work" mark="work" icon={<span className="pulse" />} live>
                    <div className="working">
                      <span className="shimmer">{WORKING[meta?.phase ?? ''] ?? 'Working…'}</span>
                    </div>
                  </Row>
                )}

                {retryable && (
                  <li className="tl-retry">
                    <Button icon={<RotateCcw size={14} />} onClick={() => void retryThread(id).then(toBottom)}>
                      Try again
                    </Button>
                  </li>
                )}
              </ol>
            )}
          </div>

          {jump && (
            <div className="jump-slot">
              <button type="button" className="jump" onClick={toBottom}>
                ↓ Latest
              </button>
            </div>
          )}

          {closed && <div className="banner static">This thread is closed.</div>}

          {state.meta && (
            <Suspense fallback={null}>
              <TerminalDock chat={state.meta.chat} thread={id} />
            </Suspense>
          )}

          <QueueCard
            queue={queue}
            onCancel={(qid) => api.cancelQueued(id, qid).catch((err) => toast(messageOf(err), 'error'))}
            onWithdraw={(item) => {
              // Back out of the queue and into the composer, where it can be rewritten.
              api
                .cancelQueued(id, item.id)
                .then(() => putInComposer(id, item.text, item.attachments ?? []))

                .catch((err) => toast(messageOf(err), 'error'));
            }}
          />
          {meta?.waiting_for_user && <PendingQuestionCard thread={id} pending={meta.waiting_for_user} />}

          {!closed && (
            <Composer
              thread={id}
              chat={state.meta?.chat}
              running={running}
              disabled={state.connection !== 'live' && state.blocks.length === 0}
              promptId={chat?.prompt}
              onPromptChange={chat && ((prompt) => api.patchChat(chat.id, { prompt }).catch((err) => toast(messageOf(err), 'error')))}
              provider={state.meta?.provider}
              contextStamp={state.blocks.at(-1)?.seq ?? 0}
              onProviderChange={async (name) => {
                // Rethrown so the composer can put its chip back: a chip left showing a server
                // the service refused would be a lie until the page was reloaded.
                try {
                  if (!name) return; // A thread always names one server; there is nothing to clear.
                } catch (err) {
                  toast(messageOf(err), 'error');
                  throw err;
                }
              }}
              canSchedule
              onSent={toBottom}
            />
          )}

          <Injections thread={id} />
        </div>
        {state.meta && <Documents chat={state.meta.chat} />}
      </div>
      <DigestDialog open={digest} id={id} onClose={() => setDigest(false)} />
    </div>
  );
}

const WORKING: Record<string, string> = {
  generating: 'Waiting for the model…',
  tools: 'Running tools…',
  compacting: 'Folding older blocks into the digest…',
};
