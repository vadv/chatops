// One thread: a timeline of everything that happened, the composer, and in the header
// the instruments that say what is going on. The transcript follows the server's
// event stream; closing the page loses nothing, since a stream can always be reopened.

import { Archive, Download, Link as LinkIcon, Pencil, RotateCcw, Trash2, TriangleAlert } from 'lucide-react';
import { lazy, Suspense, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactElement } from 'react';
import { copyLink, deleteThread, exportThread, pointThreadAt, retryThread, toggleThreadClosed } from '../lib/actions';
import { api, messageOf } from '../lib/api';
import { cx } from '../lib/cx';
import { isTyping } from '../lib/dom';
import { leavesUpward, rowsBox, stickAfter } from '../lib/follow';
import { plural } from '../lib/format';
import { between, foldTurns, runsOfNotices, timesToPrint } from '../lib/timeline';

import { PREF_THINKING } from '../lib/keys';
import { usePref } from '../lib/prefs';
import { reasoningLabel, reasoningLimit, reasoningOptions, reasoningWindow } from '../lib/reasoning';
import { navigate } from '../lib/router';
import { store, useStoreState } from '../lib/store';
import { pendingQuestionCall, resultsByCall, threadStore, useThread } from '../lib/thread';
import { toast } from '../lib/toasts';
import type { AssistantBlock } from '../lib/types';
import { openRail } from '../lib/rail';
import { useDockShortcut } from '../lib/terminals';
import { Injections } from './injections/Injections';
import { AssistantStep } from './thread/AssistantStep';
import { Minimap } from './thread/Minimap';
import { Composer, putInComposer, UnsentDraft } from './thread/Composer';
import { QueueCard } from './thread/QueueCard';

import { EmptyThread } from './thread/EmptyThread';
import { DigestChip, StatusInstrument } from './thread/Instruments';
import { PendingQuestionCard } from './thread/PendingQuestion';
import { DigestDialog } from './thread/DigestDialog';
import { Timeline } from './thread/Timeline';
import { Row, stepMark } from './thread/TimelineRows';
import { Button, Empty, Hamburger, InlineRename, Menu, PolicyControl, Spinner, policyOf } from './ui';

const RETRYABLE = new Set(['error', 'stopped', 'interrupted']);

// The terminal dock carries xterm; it is loaded when a thread page shows it, not before.
const TerminalDock = lazy(() => import('./hands/TerminalDock').then((m) => ({ default: m.TerminalDock })));

export function ThreadView({ id }: { id: string }) {
  const state = useThread(id);
  const global = useStoreState();
  const [preference, setLimit] = usePref<unknown>(PREF_THINKING, 3);
  const limit = reasoningLimit(preference);
  const showThinking = limit !== 0;
  const results = useMemo(() => resultsByCall(state.blocks), [state.blocks]);
  useDockShortcut(state.meta?.chat);
  const meta = state.meta;
  const chat = meta ? global.chats.find((c) => c.id === meta.chat) : undefined;
  const running = meta?.status === 'running';
  const closed = meta?.status === 'closed';
  const queue = meta?.queue ?? [];
  const last = state.blocks[state.blocks.length - 1];
  const streaming = last !== undefined && !last.complete && (last.kind === 'assistant' || last.kind === 'tool');
  // A block is live only while it is the turn's current block: the last one, with the turn
  // still in play. A stopped or failed turn leaves its last assistant unfinished on the wire,
  // and that unfinished block must not keep pulsing once the turn is over or a new turn begins.
  const activeSeq = running ? last?.seq : undefined;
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

  const current = useMemo(
    () => reasoningWindow(state.blocks, limit, running, !!meta?.last_error),
    [state.blocks, limit, running, meta?.last_error],
  );
  // Latch the visible parts when the reader leaves, not after the turn closes.
  const latest = useRef(current);
  useLayoutEffect(() => {
    latest.current = current;
  }, [current]);
  const [reading, setReading] = useState<typeof current | null>(null);
  const jump = reading !== null;
  const visible = reading ?? current;
  const openFrom = Math.min(visible.openFrom, current.openFrom);

  // A manually opened thought must not disappear inside Activity when the turn ends.
  const [pinned, setPinned] = useState(new Map<number, Set<number>>());
  function pin(step: number, index: number, full: boolean) {
    if (full && visible.thoughts.get(step)?.has(index)) letGo();
    setPinned((prev) => {
      const next = new Map(prev);
      const parts = new Set(prev.get(step));
      if (full) parts.add(index);
      else parts.delete(index);
      if (parts.size > 0) next.set(step, parts);
      else next.delete(step);
      return next;
    });
  }

  const [editing, setEditing] = useState(false);
  // Where the reader was when they were last at the bottom. What arrived since is `unseen`.
  const seenAt = useRef(0);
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
    const box = rowsBox(el);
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
    setReading(latest.current);
  }, []);

  // Follow the stream while the reader is at the bottom.
  useLayoutEffect(() => {
    if (stick.current) follow();
  }, [state.blocks, queue.length, follow]);

  // The minimap names a block by seq; the row that stands for it carries the same number.
  function jumpTo(asked: number) {
    const row = scroller.current?.querySelector<HTMLElement>(`[data-seq="${asked}"]`);
    if (!row) return;
    // The reader asked to go there, so the timeline stops following the bottom until they say
    // otherwise — otherwise the map would scroll up and the next block would drag it back down.
    letGo();
    row.scrollIntoView({ block: 'start', behavior: 'smooth' });
  }

  const loadingOlder = useRef(false);
  // Derived, not stored: a turn can finish while the reader sits still, and no scroll event says
  // so. A pill that only says `Latest` makes them scroll to find out whether it is worth it.
  if (stick.current) seenAt.current = state.blocks.length;
  const unseen = jump ? Math.max(0, state.blocks.length - seenAt.current) : 0;
  const bare = state.blocks.length === 0;
  // Each event with what it says about its own time and the gap above it (§8.1). One pass, so a
  // divider cannot change its mind between renders and move the rows under the reader.
  const layout = useMemo(() => {
    const times = timesToPrint(state.blocks);
    return state.blocks.map((b, i) => ({ block: b, time: times.has(b.seq), what: between(state.blocks[i - 1], b) }));
  }, [state.blocks]);
  // Only technical steps fold. Messages always divide their runs.
  const noticeRuns = useMemo(() => runsOfNotices(state.blocks), [state.blocks]);
  const folds = useMemo(() => foldTurns(state.blocks, openFrom, (step) => pinned.has(step)), [state.blocks, openFrom, pinned]);
  // Content that changes size after it is drawn (fonts, code block headers, lazy chunks landing)
  // must not shove the view around: the bottom stays the bottom while the reader follows.
  useEffect(() => {
    const el = scroller.current;
    const box = rowsBox(el);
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

  // Let go at the first sign of the reader leaving — a wheel tick, a drag, a key, a hand on the
  // scrollbar — before the next piece of the stream pulls the view back. A scroll event cannot
  // tell: a trackpad moves the view in steps far smaller than any distance worth a threshold.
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
    const onSelection = () => {
      const selection = window.getSelection();
      if (selection && !selection.isCollapsed && el.contains(selection.anchorNode)) letGo();
    };
    document.addEventListener('selectionchange', onSelection);
    el.addEventListener('wheel', onWheel, { passive: true });
    el.addEventListener('touchstart', onTouchStart, { passive: true });
    el.addEventListener('touchmove', onTouchMove, { passive: true });
    el.addEventListener('pointerdown', onPointer);
    window.addEventListener('keydown', onKey);
    return () => {
      document.removeEventListener('selectionchange', onSelection);
      el.removeEventListener('wheel', onWheel);
      el.removeEventListener('touchstart', onTouchStart);
      el.removeEventListener('touchmove', onTouchMove);
      el.removeEventListener('pointerdown', onPointer);
      window.removeEventListener('keydown', onKey);
    };
  }, [letGo]);

  function onScroll() {
    const el = scroller.current;
    if (!el) return;
    const top = el.scrollTop;
    const down = top >= lastTop.current;
    lastTop.current = top;
    const near = el.scrollHeight - top - el.clientHeight < 80;
    const following = stickAfter(stick.current, near, down, programmatic.current);
    if (following && !stick.current) {
      stick.current = true;
      setReading(null);
    } else if (!following) letGo();
    // The top of the thread is where the reader is asking for more (§8.9): the button used to be
    // the only way, and it sat above the first row they were trying to read.
    if (top < 120 && state.hasMore && !loadingOlder.current) void loadOlder();
    rememberAnchor();
  }

  function toBottom() {
    stick.current = true;
    setReading(null);
    seenAt.current = state.blocks.length;
    follow();
  }

  /**
   * The rows above the ones loaded, keeping the reader where they were: the scroll jumps by the
   * height the new rows added, or the thread would slide out from under them.
   */
  async function loadOlder() {
    const el = scroller.current;
    if (loadingOlder.current || !state.hasMore) return;
    loadingOlder.current = true;
    try {
      const before = el?.scrollHeight ?? 0;
      letGo();
      await threadStore(id).loadOlder();
      requestAnimationFrame(() => {
        if (el) el.scrollTop += el.scrollHeight - before;
      });
    } finally {
      loadingOlder.current = false;
    }
  }

  if (state.error === 'not-found') {
    return (
      <div className="center-page">
        <Empty icon={null} title="This thread is gone" action={<Button onClick={() => navigate('/')}>Back home</Button>}>
          <UnsentDraft thread={id} />
        </Empty>
      </div>
    );
  }

  const waitingCall = pendingQuestionCall(state.blocks, meta?.waiting_for_user);

  const older = state.total > state.blocks.length ? state.total - state.blocks.length : 0;
  const empty = state.blocks.length === 0 && queue.length === 0;

  /** One assistant step as a row of the timeline — the same row, folded or not. */
  const stepRow = (block: AssistantBlock, key: number): ReactElement => (
    <Row
      key={block.seq}
      seq={block.seq}
      ts={block.ts}
      kind="assistant"
      live={!block.complete && block.seq === activeSeq}
      mark={stepMark(block)}
      time={key === 0}
    >
      <AssistantStep
        block={block}
        prev={prevUsage.get(block.seq)}
        results={results}
        showThinking={showThinking}
        liveOutput={state.live}
        chat={state.meta?.chat}
        waitingCall={waitingCall}
        thoughts={visible.thoughts.get(block.seq)}
        paused={jump}
        onPin={block.seq >= openFrom || pinned.has(block.seq) ? pin : undefined}
        turnRunning={running}
        active={block.seq === activeSeq}
      />
    </Row>
  );

  return (
    <div className="thread">
      {/* One row, 40px (§6): where this is, what the turn is doing, what the model may do,
          and the thread's own menu. Creating and opening things is the rail's job. */}
      <header className={`topbar${chat?.mode === 'act' ? ' is-act' : ''}`}>
        <Hamburger />
        <div className="topbar-heading">
          <button
            type="button"
            className="crumb"
            data-tip={chat ? 'Chat resources' : undefined}
            aria-label={chat ? `Resources of ${chat.title || 'this chat'}` : 'Chat resources'}
            disabled={!chat}
            onClick={() => chat && openRail(chat.id)}
          >
            {chat?.title ?? 'chat'}
          </button>
          <span className="crumb-sep" aria-hidden="true">
            ›
          </span>
          {editing ? (
            <InlineRename
              initial={meta?.title ?? ''}
              label="Thread title"
              className="title-input"
              onSave={(title) => api.patchThread(id, { title }).catch((err) => toast(messageOf(err), 'error'))}
              onDone={() => setEditing(false)}
            />
          ) : (
            <button
              type="button"
              className="page-title"
              data-tip="Rename"
              onClick={(e) => {
                if (e.detail > 1) return;
                setEditing(true);
              }}
              onDoubleClick={() => setEditing(true)}
            >
              <span className="ellipsis">{meta?.title || <em>untitled</em>}</span>
              <Pencil size={13} className="title-edit" />
            </button>
          )}
          {meta && meta.digest_upto > 0 && <DigestChip upto={meta.digest_upto} onOpen={() => setDigest(true)} />}
        </div>
        <div className="topbar-tools">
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
            <Menu label="Thread actions" panelClassName="thread-menu">
              <button type="button" className="menu-item" onClick={() => void toggleThreadClosed(meta)}>
                {closed ? <RotateCcw size={14} /> : <Archive size={14} />}
                {closed ? 'Reopen thread' : 'Close thread'}
              </button>
              <div className="menu-note">Live reasoning</div>
              <div className="segmented" role="group" aria-label="Live reasoning">
                {reasoningOptions.map((n) => (
                  <button
                    key={n}
                    type="button"
                    className={cx(n === limit && 'active')}
                    aria-pressed={n === limit}
                    onClick={() => setLimit(n)}
                  >
                    {reasoningLabel(n)}
                  </button>
                ))}
              </div>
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
          {state.connection === 'failed' && !empty && (
            <div className="banner" role="alert">
              <TriangleAlert size={15} /> <span className="ellipsis">{state.error}</span>
              <Button size="s" icon={<RotateCcw size={13} />} onClick={() => threadStore(id).retry()}>
                Try again
              </Button>
            </div>
          )}

          <div className="scroller" ref={scroller} onScroll={onScroll}>
            <div className="tl-wrap">
              <Minimap blocks={state.blocks} onJump={jumpTo} />
              {/* A loaded meta is history even at zero blocks: the service answered, so the wait
                  ends and the connection shows honestly beside an empty thread. */}
              {empty && state.connection === 'failed' ? (
                <div className="thread-wait failed" role="alert">
                  <TriangleAlert size={15} /> <span>{state.error ?? 'This thread could not be opened.'}</span>
                  <Button size="s" icon={<RotateCcw size={13} />} onClick={() => threadStore(id).retry()}>
                    Try again
                  </Button>
                </div>
              ) : empty && state.connection !== 'live' && state.meta == null ? (
                <div className="thread-wait" role="status">
                  <Spinner /> <span className="shimmer">Opening thread…</span>
                </div>
              ) : empty && !running ? (
                <EmptyThread onPick={(text) => putInComposer(id, text)} />
              ) : (
                <Timeline
                  id={id}
                  layout={layout}
                  folds={folds}
                  noticeRuns={noticeRuns}
                  step={stepRow}
                  jobs={global.jobs}
                  chatId={state.meta?.chat ?? ''}
                  running={running}
                  streaming={streaming}
                  last={last}
                  phase={meta?.phase}
                  retryable={retryable}
                  older={older}
                  hasMore={state.hasMore}
                  onMore={() => void loadOlder()}
                  onRetry={() => void retryThread(id).then(toBottom)}
                />
              )}
            </div>
          </div>

          {jump && (
            <div className="jump-slot">
              <button type="button" className="jump" onClick={toBottom}>
                ↓ {unseen > 0 ? plural(unseen, 'new message') : 'Latest'}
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
              disabled={state.connection !== 'live' && state.blocks.length === 0 && state.meta == null}
              promptId={chat?.prompt}
              provider={state.meta?.provider}
              contextStamp={state.blocks.at(-1)?.seq ?? 0}
              onProviderChange={(name) => pointThreadAt(id, name)}
              canSchedule
              onSent={toBottom}
            />
          )}

          <Injections thread={id} />
        </div>
      </div>
      <DigestDialog open={digest} id={id} onClose={() => setDigest(false)} />
    </div>
  );
}
