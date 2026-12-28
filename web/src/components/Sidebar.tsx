// The left column in navigation mode: one quiet list of chats, each opening onto its threads
// right under it — no section headings repeated per chat, no resources mounted. Pinned threads,
// by id alone on the device, rise above the list. The chat's
// things (containers, shells, schedule, files, secrets) live one click away in the resources
// view ChatRail draws in this same column, and the filter answers across every chat at once,
// collapsed and closed ones included.
//
// Expanding a chat never navigates: browsing one chat's threads must not interrupt the
// conversation on screen. Opening the chat page is its own gesture, on the title.

import {
  Archive,
  ArchiveRestore,
  ChevronRight,
  CircleHelp,
  Layers,
  MessageSquare,
  Package,
  Pencil,
  Pin,
  PinOff,
  Plus,
  Search,
  Settings2,
  Square,
  Trash2,
  Unlock,
  X,
} from 'lucide-react';
import { memo, useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { deleteChat, deleteThread, startChat, startThread, stopThread, toggleThreadClosed } from '../lib/actions';
import { api, messageOf } from '../lib/api';
import { cx } from '../lib/cx';
import { isTyping } from '../lib/dom';
import { phaseLabel } from '../lib/phases';
import { usePref } from '../lib/prefs';
import { navigate, useRoute } from '../lib/router';
import { narrow, toggleSidebar, useSidebar } from '../lib/shell';
import { threadSignal, type Seen } from '../lib/signals';
import { threadsOf, useStoreState, type State } from '../lib/store';
import type { ChatMeta, ThreadMeta } from '../lib/types';
import { toast } from '../lib/toasts';
import { Attention } from './rail/Attention';
import { ChatRail } from './rail/ChatRail';
import { Foot } from './rail/Foot';
import { useRailRequest } from '../lib/rail';
import { Equalizer, IconButton, InlineRename, Menu, RelTime, StatusDot, ThreadRing } from './ui';
import { palette } from './Palette';

/** Pages that list threads without saying what was read show them as read. */
const NO_SEEN: Seen = {};

/** The newest threads a chat shows in the open; the rest wait behind one quiet line. */
const RECENT_THREADS = 3;

/** Pinned threads, by id and nothing else: the device holds no titles, and a pin outlives
 *  its thread nowhere — an id the load no longer knows is dropped where it is read. */
const PREF_PINNED = 'chat.pinnedThreads';

function usePinned(): [string[], (id: string) => void, (ids: string[]) => void] {
  const [ids, setIds] = usePref<string[]>(PREF_PINNED, []);
  const toggle = (id: string) => setIds(ids.includes(id) ? ids.filter((x) => x !== id) : [...ids, id]);
  return [ids, toggle, setIds];
}

export const ThreadRow = memo(function ThreadRow({ thread, active, seen = NO_SEEN }: { thread: ThreadMeta; active: boolean; seen?: Seen }) {
  const running = thread.status === 'running';
  // A manual fold keeps the thread idle, so the phase — not `running` — is what marks it busy;
  // the row has to say `compacting` outside the open thread too.
  const compacting = thread.phase === 'compacting';
  const signal = threadSignal(thread, seen);
  const [pinned, togglePin] = usePinned();
  const isPinned = pinned.includes(thread.id);
  // The name edits where it stands: a double-click on it, or the menu's Rename.
  const [renaming, setRenaming] = useState(false);
  return (
    <div className={cx('row thread-row', active && 'active')} data-thread={thread.id}>
      {renaming ? (
        <InlineRename
          initial={thread.title}
          label="Thread title"
          className="row-rename"
          onSave={(title) => api.patchThread(thread.id, { title }).catch((err) => toast(messageOf(err), 'error'))}
          onDone={() => setRenaming(false)}
        />
      ) : (
        <button
          type="button"
          className="row-link"
          onClick={(e) => {
            // The second click of a double-click belongs to the rename, not to navigation.
            if (e.detail > 1) return;
            navigate(`/t/${thread.id}`);
          }}
          onDoubleClick={() => setRenaming(true)}
          data-tip={thread.title || 'untitled'}
        >
          {signal === 'waiting' ? (
            <CircleHelp size={13} className="row-wait" aria-label="waiting for you" />
          ) : running ? (
            <Equalizer />
          ) : (
            <StatusDot status={thread.status} failed={signal === 'error'} />
          )}
          <span className={cx('row-title', 'ellipsis', signal === 'unread' && 'unread')}>{thread.title || <em>untitled</em>}</span>
          {signal === 'waiting' ? (
            <span className="row-phase wait">needs you</span>
          ) : running || compacting ? (
            <span className="row-phase">{phaseLabel(thread.phase)}</span>
          ) : signal === 'error' ? (
            <span className="row-phase failed">error</span>
          ) : thread.status === 'closed' ? (
            <span className="row-time">closed</span>
          ) : (
            <RelTime ts={thread.updated} className="row-time" />
          )}
        </button>
      )}
      {!renaming && (
        <Menu label="Thread actions">
          <button
            type="button"
            className="menu-item"
            title="A pin keeps a thread at hand. It does not keep it out of the trash."
            onClick={() => togglePin(thread.id)}
          >
            {isPinned ? <PinOff size={14} /> : <Pin size={14} />} {isPinned ? 'Unpin' : 'Pin'}
          </button>
          <button type="button" className="menu-item" onClick={() => setRenaming(true)}>
            <Pencil size={14} /> Rename
          </button>
          {running && (
            <button type="button" className="menu-item" onClick={() => void stopThread(thread.id)}>
              <Square size={13} /> Stop
            </button>
          )}
          <button type="button" className="menu-item" onClick={() => void toggleThreadClosed(thread)}>
            {thread.status === 'closed' ? <ArchiveRestore size={14} /> : <Archive size={14} />}
            {thread.status === 'closed' ? 'Reopen' : 'Close'}
          </button>
          <div className="menu-sep" />
          <button type="button" className="menu-item danger" onClick={() => void deleteThread(thread)}>
            <Trash2 size={14} /> Delete
          </button>
        </Menu>
      )}
    </div>
  );
});

/** One chat: its row, and — when unfolded — its threads and the archive behind one line. */
const ChatGroup = memo(function ChatGroup({
  chat,
  state,
  open,
  active,
  activeThread,
  archiveOpen,
  olderOpen,
  onToggle,
  onArchiveToggle,
  onOlderToggle,
  onResources,
}: {
  chat: ChatMeta;
  state: State;
  open: boolean;
  active: boolean;
  activeThread?: string;
  /** The closed threads of this chat are shown. */
  archiveOpen: boolean;
  /** The older open threads of this chat are shown. */
  olderOpen: boolean;
  /** Fold or unfold the threads. Never navigates: browsing must not interrupt the conversation. */
  onToggle: () => void;
  onArchiveToggle: () => void;
  onOlderToggle: () => void;
  /** Open this chat's resources in the column. */
  onResources: () => void;
}) {
  const threads = useMemo(() => threadsOf(state, chat.id), [state, chat.id]);
  const [renaming, setRenaming] = useState(false);
  const openThreads = threads.filter((t) => t.status !== 'closed');
  const closedThreads = threads.filter((t) => t.status === 'closed');
  // The three newest stay in the open. A thread with work in it, a question in it, or the one
  // the route rests on stays however old it is; the rest wait behind one quiet line.
  const stays = (t: ThreadMeta, i: number) => i < RECENT_THREADS || t.id === activeThread || t.status === 'running' || !!t.waiting_for_user;
  const visible = openThreads.filter(stays);
  const older = openThreads.filter((t, i) => !stays(t, i));

  return (
    <section className="chat-group">
      <div className={cx('row chat-row', active && 'active')}>
        {renaming ? (
          <InlineRename
            initial={chat.title}
            label="Chat title"
            className="row-rename"
            onSave={(title) => api.patchChat(chat.id, { title }).catch((err) => toast(messageOf(err), 'error'))}
            onDone={() => setRenaming(false)}
          />
        ) : (
          <>
            <button
              type="button"
              className="chat-chev"
              aria-expanded={open}
              aria-label={open ? `Fold ${chat.title || 'this chat'}` : `Unfold ${chat.title || 'this chat'}`}
              onClick={onToggle}
            >
              <ChevronRight size={13} className={cx('chev', open && 'open')} />
            </button>
            <button
              type="button"
              className="row-link"
              onClick={(e) => {
                if (e.detail > 1) return; // a double-click renames; it does not navigate twice
                navigate(`/c/${chat.id}/settings`);
              }}
              onDoubleClick={() => setRenaming(true)}
              data-tip={chat.title || 'untitled'}
            >
              <ThreadRing threads={threads} seen={state.seen} />
              <span className="row-title ellipsis">{chat.title || <em>untitled</em>}</span>
              {chat.mode === 'act' && <Unlock size={11} className="mode-mark" aria-label="act mode" />}
              <span className="count-badge" data-tip={`${openThreads.length} threads`}>
                {openThreads.length}
              </span>
            </button>
          </>
        )}
        {/* A thread of this chat, one click away, without hunting through the chat page. */}
        {!renaming && (
          <IconButton
            size="s"
            className="row-add"
            label={`New thread in ${chat.title || 'this chat'}`}
            icon={<Plus size={13} />}
            onClick={() => void startThread(chat.id)}
          />
        )}
        {!renaming && (
          <IconButton
            size="s"
            className="row-res"
            label={`Resources of ${chat.title || 'this chat'}`}
            icon={<Package size={15} />}
            onClick={onResources}
          />
        )}
        {!renaming && (
          <Menu label="Chat actions">
            <button type="button" className="menu-item" onClick={() => navigate(`/c/${chat.id}`)}>
              <MessageSquare size={14} /> Open chat
            </button>

            <button type="button" className="menu-item" onClick={() => navigate(`/c/${chat.id}/settings`)}>
              <Settings2 size={14} /> Settings
            </button>
            <button type="button" className="menu-item" onClick={() => setRenaming(true)}>
              <Pencil size={14} /> Rename
            </button>
            <div className="menu-sep" />
            <button type="button" className="menu-item danger" onClick={() => void deleteChat(chat)}>
              <Trash2 size={14} /> Delete chat
            </button>
          </Menu>
        )}
      </div>
      {/* One level of threads, right under the chat: the list stays a list, not a tree. */}
      {open && (
        <div className="chat-threads">
          {openThreads.length === 0 && <div className="rail-empty">No threads yet.</div>}
          {visible.map((t) => (
            <ThreadRow key={t.id} thread={t} active={t.id === activeThread} seen={state.seen} />
          ))}
          {older.length > 0 && (
            <>
              <button type="button" className="chat-older" aria-expanded={olderOpen} onClick={onOlderToggle}>
                <ChevronRight size={11} className={cx('chev', olderOpen && 'open')} />
                {olderOpen ? 'Hide' : 'Show'} <span className="num">{older.length}</span> older
              </button>
              {olderOpen && older.map((t) => <ThreadRow key={t.id} thread={t} active={t.id === activeThread} seen={state.seen} />)}
            </>
          )}
          {closedThreads.length > 0 && (
            <>
              <button type="button" className="chat-archive" aria-expanded={archiveOpen} onClick={onArchiveToggle}>
                <ChevronRight size={11} className={cx('chev', archiveOpen && 'open')} />
                {archiveOpen ? 'Hide' : 'Show'} {closedThreads.length} closed
              </button>
              {archiveOpen &&
                closedThreads.map((t) => <ThreadRow key={t.id} thread={t} active={t.id === activeThread} seen={state.seen} />)}
            </>
          )}
        </div>
      )}
    </section>
  );
});

/** What the filter found: matching threads from every chat, collapsed and closed ones included. */
const FilterResults = memo(function FilterResults({
  state,
  chats,
  hits,
  selected,
  onOpenThread,
  onOpenChat,
}: {
  state: State;
  chats: ChatMeta[];
  hits: { thread: ThreadMeta; chat: ChatMeta }[];
  /** The result the arrows rest on: highlighted, and the one Enter opens. */
  selected: number;
  onOpenThread: (thread: ThreadMeta) => void;
  onOpenChat: (chat: ChatMeta) => void;
}) {
  if (chats.length === 0 && hits.length === 0) return <div className="side-empty">Nothing matches.</div>;

  return (
    <section className="side-section" aria-label="Search results">
      <h3 className="side-heading">
        results <span className="side-count num">{chats.length + hits.length}</span>
      </h3>
      <div className="side-results" role="listbox" id="sidebar-results" aria-label="Search results">
        {chats.map((c, i) => (
          <div
            className={cx('row', 'side-option', i === selected && 'selected')}
            key={c.id}
            role="option"
            id={`side-opt-${i}`}
            aria-selected={i === selected}
          >
            <button type="button" className="row-link" onClick={() => onOpenChat(c)} data-tip={c.title || 'untitled'}>
              <MessageSquare size={13} className="row-glyph" aria-hidden="true" />
              <span className="row-title ellipsis">{c.title || <em>untitled</em>}</span>
              <span className="row-time">chat</span>
            </button>
          </div>
        ))}
        {hits.map(({ thread, chat }, i) => {
          const at = chats.length + i;
          const signal = threadSignal(thread, state.seen);
          return (
            <div
              className={cx('row', 'side-option', at === selected && 'selected')}
              key={thread.id}
              role="option"
              id={`side-opt-${at}`}
              aria-selected={at === selected}
            >
              <button type="button" className="row-link" onClick={() => onOpenThread(thread)} data-tip={thread.title || 'untitled'}>
                {signal === 'waiting' ? (
                  <CircleHelp size={13} className="row-wait" aria-label="waiting for you" />
                ) : thread.status === 'running' ? (
                  <Equalizer />
                ) : (
                  <StatusDot status={thread.status} failed={signal === 'error'} />
                )}
                <span className={cx('row-title', 'ellipsis')}>{thread.title || <em>untitled</em>}</span>
                <span className="row-chat ellipsis">{chat.title || 'untitled'}</span>
                {thread.status === 'closed' ? (
                  <span className="row-time">closed</span>
                ) : (
                  <RelTime ts={thread.updated} className="row-time" />
                )}
              </button>
            </div>
          );
        })}
      </div>
    </section>
  );
});

export function Sidebar({ onHelp }: { onHelp: () => void }) {
  const state = useStoreState();
  const route = useRoute();
  const shell = useSidebar();
  const [query, setQuery] = useState('');
  const [selected, setSelected] = useState(0);
  const [expanded, setExpanded] = useState<Record<string, boolean>>({});
  const [archive, setArchive] = useState<Record<string, boolean>>({});
  const [older, setOlder] = useState<Record<string, boolean>>({});
  /** The chat whose resources the column shows, in place of the conversation list. */
  const [resources, setResources] = useRailRequest();
  const listTop = useRef(0);
  const filterRef = useRef<HTMLInputElement>(null);
  // The asked effect reads the shell's state without re-running when the shell changes:
  // reopening the column on every later toggle would fight the operator.
  const shellRef = useRef(shell);
  useEffect(() => {
    shellRef.current = shell;
  }, [shell]);
  // Which thread was last revealed, so a deep link or a switch unfolds its chat exactly once.
  const revealed = useRef<string | null>(null);

  const [page, id] = route.parts;
  const activeChat = page === 'c' ? id : page === 't' ? state.threads[id ?? '']?.chat : undefined;
  const activeThread = page === 't' ? id : undefined;

  const [pinned, togglePin, setPinned] = usePinned();
  // A pin outlives its thread nowhere: ids the load no longer knows are dropped once, on the
  // device, so the section never decorates itself for a thread that is not there.
  useEffect(() => {
    if (!state.ready) return;
    const live = pinned.filter((pinId) => state.threads[pinId]);
    if (live.length !== pinned.length) setPinned(live);
  }, [pinned, setPinned, state.ready, state.threads]);
  const pinnedThreads = useMemo(
    () => pinned.filter((pinId) => state.threads[pinId]).map((pinId) => state.threads[pinId]),
    [pinned, state.threads],
  );

  // What the field answers with, in the order it is shown: matching chats first, then threads.
  const q = query.trim().toLowerCase();
  const matchChats = useMemo(() => (q ? state.chats.filter((c) => c.title.toLowerCase().includes(q)) : []), [state.chats, q]);
  const matchHits = useMemo(() => {
    if (!q) return [] as { thread: ThreadMeta; chat: ChatMeta }[];
    const found: { thread: ThreadMeta; chat: ChatMeta }[] = [];
    for (const c of state.chats) {
      for (const t of threadsOf(state, c.id)) {
        if (t.title.toLowerCase().includes(q)) found.push({ thread: t, chat: c });
      }
    }
    return found;
  }, [state, q]);
  const searching = q.length > 0;
  const optionCount = matchChats.length + matchHits.length;

  // The highlighted result stays in view while the arrows walk the list; the field keeps focus.
  useEffect(() => {
    if (!searching) return;
    document.querySelector(`#side-opt-${selected}`)?.scrollIntoView({ block: 'nearest' });
  }, [searching, selected]);

  // A chat with a question waiting opens by itself: the answer is one click away.
  const needsYou = useMemo(
    () => new Set(state.chats.filter((c) => threadsOf(state, c.id).some((t) => t.waiting_for_user)).map((c) => c.id)),
    [state],
  );

  const restoreList = useCallback((el: HTMLElement | null) => {
    if (!el) return;
    el.scrollTop = listTop.current;
    return () => {
      listTop.current = el.scrollTop;
    };
  }, []);

  // "/" puts the cursor in the filter, as long as the user is not typing elsewhere.
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== '/' || isTyping(e) || e.metaKey || e.ctrlKey || e.altKey || palette.open) return;
      e.preventDefault();
      setResources(null);
      const s = shellRef.current;
      if (narrow() ? !s.drawer : !s.open) toggleSidebar();
      requestAnimationFrame(() => filterRef.current?.focus());
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [setResources]);

  // Something outside the column asked it to show one thing about one chat: the resources view
  // opens on it, and the column shows itself — a palette ask from a hidden rail or a shut
  // drawer has to arrive somewhere visible.
  useEffect(() => {
    if (!resources) return;
    const s = shellRef.current;
    if (narrow() ? !s.drawer : !s.open) toggleSidebar();
  }, [resources]);

  // The routed thread is revealed where it lives: its chat unfolds, the archive opens with it
  // when the thread is closed, and the row comes into view. Once per visit, so folding a chat
  // by hand sticks while its thread stays on screen — and returning to the thread reveals it
  // again. The claim is made only once the thread is here: a deep link may name a thread the
  // load has not answered with yet, and that reveal is owed, not lost.
  useEffect(() => {
    if (!activeThread) {
      revealed.current = null;
      return;
    }
    if (revealed.current === activeThread) return;
    const t = state.threads[activeThread];
    if (!t) return;
    revealed.current = activeThread;
    setExpanded((e) => (e[t.chat] ? e : { ...e, [t.chat]: true }));
    if (t.status === 'closed') setArchive((a) => (a[t.chat] ? a : { ...a, [t.chat]: true }));
    // The row belongs to a tree React has not committed yet — the unfold above lands on the
    // render after this effect. Look for it on the frames that follow, and never build a
    // selector out of the route: the id is data, not syntax.
    let tries = 0;
    let raf = 0;
    const reveal = () => {
      const row = [...document.querySelectorAll<HTMLElement>('.thread-row')].find((el) => el.getAttribute('data-thread') === activeThread);
      if (row) row.scrollIntoView({ block: 'nearest' });
      else if (tries++ < 30) raf = requestAnimationFrame(reveal);
    };
    raf = requestAnimationFrame(reveal);
    return () => cancelAnimationFrame(raf);
  }, [activeThread, state.threads]);

  /** Open a thread from the filter: go there, fold the filter away, and show where it lives. */
  const openThread = (thread: ThreadMeta) => {
    setQuery('');
    setSelected(0);
    setExpanded((e) => ({ ...e, [thread.chat]: true }));
    if (thread.status === 'closed') setArchive((a) => ({ ...a, [thread.chat]: true }));
    navigate(`/t/${thread.id}`);
  };

  /** Open a matching chat from the filter: its settings are the chat's door in this column. */
  const openChat = (chat: ChatMeta) => {
    setQuery('');
    setSelected(0);
    setExpanded((e) => ({ ...e, [chat.id]: true }));
    navigate(`/c/${chat.id}/settings`);
  };

  // There is no service-wide server to switch to: each thread names its own, and the default
  // a new thread starts on is set on the Model page. The sidebar only says which that is.
  const providers = state.providers;
  const fallback = providers?.providers.find((p) => p.name === providers.default);
  const resourcesChat = resources && state.chats.find((c) => c.id === resources.chat);

  return (
    <aside className="sidebar">
      {/* The head row: the mark and the one primary gesture. The field under it answers across
          every chat: the arrows walk the results, ⏎ opens the highlighted one, ⌘K still hands
          the query to the palette. A new chat lives here and nowhere else. */}
      {!resourcesChat && (
        <div className="sidebar-top">
          <div className="sidebar-head">
            <button type="button" className="brand" onClick={() => navigate('/')} data-tip="Home">
              <Layers size={17} className="brand-mark" aria-hidden="true" />
              <span className="brand-word">ChatOps</span>
            </button>
            <button type="button" className="new-chat" aria-label="New chat" onClick={() => void startChat(state.prompts[0]?.id)}>
              <Plus size={14} aria-hidden="true" />
              <span className="new-chat-word">New chat</span>
            </button>
          </div>
          <div className="filter">
            <Search size={13} aria-hidden="true" />
            <input
              ref={filterRef}
              className="filter-input"
              placeholder="Search chats and threads"
              aria-label="Search chats and threads"
              role="combobox"
              aria-expanded={searching}
              aria-controls="sidebar-results"
              aria-activedescendant={searching && optionCount > 0 ? `side-opt-${selected}` : undefined}
              autoComplete="off"
              spellCheck={false}
              value={query}
              onChange={(e) => {
                setQuery(e.target.value);
                setSelected(0);
              }}
              onKeyDown={(e) => {
                if (e.key === 'Escape') {
                  setQuery('');
                  setSelected(0);
                  filterRef.current?.blur();
                } else if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
                  if (optionCount === 0) return;
                  e.preventDefault();
                  setSelected((i) => (e.key === 'ArrowDown' ? Math.min(i + 1, optionCount - 1) : Math.max(i - 1, 0)));
                } else if (e.key === 'Enter') {
                  e.preventDefault();
                  // Enter opens the best visible result; with nothing to open the palette takes it.
                  if (selected < matchChats.length) openChat(matchChats[selected]);
                  else if (selected - matchChats.length < matchHits.length) openThread(matchHits[selected - matchChats.length].thread);
                  else palette.show(query);
                }
              }}
            />
            {query ? (
              <button
                type="button"
                className="filter-clear"
                onClick={() => {
                  setQuery('');
                  setSelected(0);
                }}
                aria-label="Clear"
              >
                <X size={12} />
              </button>
            ) : (
              <kbd aria-hidden="true">/</kbd>
            )}
            {query ? <kbd aria-hidden="true">⏎</kbd> : null}
          </div>
        </div>
      )}

      {resourcesChat ? (
        <div className="sidebar-resources">
          <ChatRail
            key={resourcesChat.id}
            chat={resourcesChat}
            state={state}
            currentThread={activeThread}
            request={resources}
            onBack={() => setResources(null)}
          />
        </div>
      ) : (
        <nav className="sidebar-list" aria-label="Chats" ref={restoreList}>
          {query.trim() ? (
            <FilterResults
              state={state}
              chats={matchChats}
              hits={matchHits}
              selected={selected}
              onOpenThread={openThread}
              onOpenChat={openChat}
            />
          ) : (
            <>
              <Attention state={state} />
              {pinnedThreads.length > 0 && (
                <section className="side-section" aria-label="Pinned threads">
                  <h3 className="side-heading">
                    pinned <span className="side-count">{pinnedThreads.length}</span>
                  </h3>
                  {pinnedThreads.map((t) => (
                    <div className={cx('row', 'pin-row', activeThread === t.id && 'active')} key={t.id}>
                      <button type="button" className="row-link" onClick={() => navigate(`/t/${t.id}`)} data-tip={t.title || 'untitled'}>
                        <StatusDot status={t.status} failed={threadSignal(t, state.seen) === 'error'} />
                        <span className="row-title ellipsis">{t.title || <em>untitled</em>}</span>
                        <span className="row-chat ellipsis">{state.chats.find((c) => c.id === t.chat)?.title || 'untitled'}</span>
                      </button>
                      <IconButton
                        size="s"
                        className="pin-remove"
                        label={`Unpin ${t.title || 'untitled'}`}
                        icon={<PinOff size={13} />}
                        onClick={() => togglePin(t.id)}
                      />
                    </div>
                  ))}
                </section>
              )}
              <section className="side-section" aria-label="Chats">
                <h3 className="side-heading">
                  chats <span className="side-count">{state.chats.length}</span>
                </h3>
                {state.chats.map((chat) => (
                  <ChatGroup
                    key={chat.id}
                    chat={chat}
                    state={state}
                    open={expanded[chat.id] ?? (chat.id === activeChat || needsYou.has(chat.id))}
                    active={chat.id === activeChat}
                    activeThread={activeThread}
                    archiveOpen={archive[chat.id] ?? false}
                    olderOpen={older[chat.id] ?? false}
                    onToggle={() =>
                      setExpanded((e) => ({
                        ...e,
                        [chat.id]: !(e[chat.id] ?? (chat.id === activeChat || needsYou.has(chat.id))),
                      }))
                    }
                    onArchiveToggle={() => setArchive((a) => ({ ...a, [chat.id]: !a[chat.id] }))}
                    onOlderToggle={() => setOlder((o) => ({ ...o, [chat.id]: !o[chat.id] }))}
                    onResources={() => setResources({ chat: chat.id })}
                  />
                ))}
                {state.chats.length === 0 && <div className="side-empty">{state.ready ? 'No chats yet.' : 'Loading…'}</div>}
              </section>
            </>
          )}
        </nav>
      )}

      <Foot state={state} provider={fallback?.name} onHelp={onHelp} />
    </aside>
  );
}
