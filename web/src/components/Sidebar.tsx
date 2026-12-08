// The left column: a way into everything, each chat ringed by what its threads are to the
// operator — a question waiting for an answer, an error, work in progress, news.

import {
  Archive,
  ArchiveRestore,
  CalendarClock,
  Check,
  CircleHelp,
  ChevronRight,
  Cpu,
  Keyboard,
  MessageSquare,
  Pencil,
  Plus,
  Search,
  Settings as SettingsIcon,
  Square,
  Trash2,
  Unlock,
  X,
} from 'lucide-react';
import { memo, useEffect, useMemo, useRef, useState } from 'react';
import { deleteChat, deleteThread, startChat, startThread, stopThread, toggleThreadClosed } from '../lib/actions';
import { api, messageOf } from '../lib/api';
import { cx } from '../lib/cx';
import { isTyping } from '../lib/dom';
import { phaseLabel } from '../lib/phases';
import { navigate, useRoute } from '../lib/router';
import { threadSignal, type Seen } from '../lib/signals';
import { threadsOf, useStoreState, type State } from '../lib/store';
import type { ChatMeta, ThreadMeta } from '../lib/types';
import { toast } from '../lib/toasts';
import { FreshnessChip } from './FreshnessChip';
import { Button, Equalizer, IconButton, InlineRename, Menu, RelTime, StatusDot, ThreadRing } from './ui';
import { palette } from './Palette';

/** Pages that list threads without saying what was read show them as read. */
const NO_SEEN: Seen = {};
export const ThreadRow = memo(function ThreadRow({ thread, active, seen = NO_SEEN }: { thread: ThreadMeta; active: boolean; seen?: Seen }) {
  const running = thread.status === 'running';
  const signal = threadSignal(thread, seen);
  // The name edits where it stands: a double-click on it, or the menu's Rename.
  const [renaming, setRenaming] = useState(false);
  return (
    <div className={cx('row thread-row', active && 'active')}>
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
            <CircleHelp size={13} className="row-wait" />
          ) : running ? (
            <Equalizer />
          ) : (
            <StatusDot status={thread.status} failed={signal === 'error'} />
          )}
          <span className={cx('row-title', 'ellipsis', signal === 'unread' && 'unread')}>{thread.title || <em>untitled</em>}</span>
          {signal === 'waiting' ? (
            <span className="row-phase wait">needs you</span>
          ) : running ? (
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

const ChatGroup = memo(function ChatGroup({
  chat,
  state,
  open,
  active,
  activeThread,
  onToggle,
}: {
  chat: ChatMeta;
  state: State;
  open: boolean;
  active: boolean;
  activeThread?: string;
  onToggle: () => void;
}) {
  const threads = useMemo(() => threadsOf(state, chat.id), [state, chat.id]);
  const [renaming, setRenaming] = useState(false);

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
          <button
            type="button"
            className="row-link"
            onClick={(e) => {
              if (e.detail > 1) return; // a double-click renames; it does not fold twice
              onToggle();
            }}
            onDoubleClick={() => setRenaming(true)}
            data-tip={chat.title || 'untitled'}
          >
            <ChevronRight size={13} className={cx('chev', open && 'open')} />
            <ThreadRing threads={threads} seen={state.seen} />
            <span className="row-title ellipsis">{chat.title || <em>untitled</em>}</span>
            {chat.mode === 'act' && <Unlock size={11} className="mode-mark" aria-label="act mode" />}
            <span className="count-badge" data-tip={`${threads.length} threads`}>
              {threads.length}
            </span>
          </button>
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
          <Menu label="Chat actions">
            <button
              type="button"
              className="menu-item"
              onClick={() => {
                navigate(`/c/${chat.id}`);
              }}
            >
              <MessageSquare size={14} /> Open chat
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
      {open && (
        <div className="chat-threads">
          {threads.length ? (
            threads.map((t) => <ThreadRow key={t.id} thread={t} active={t.id === activeThread} seen={state.seen} />)
          ) : (
            <button type="button" className="chat-empty" onClick={() => navigate(`/c/${chat.id}`)}>
              No threads yet
            </button>
          )}
        </div>
      )}
    </section>
  );
});

export function Sidebar({ onHelp }: { onHelp: () => void }) {
  const state = useStoreState();
  const route = useRoute();
  const [query, setQuery] = useState('');
  const [expanded, setExpanded] = useState<Record<string, boolean>>({});
  const filterRef = useRef<HTMLInputElement>(null);

  const [page, id] = route.parts;
  const activeChat = page === 'c' ? id : page === 't' ? state.threads[id ?? '']?.chat : undefined;
  const activeThread = page === 't' ? id : undefined;

  // A chat with a question waiting opens by itself: the answer is one click away.
  const needsYou = useMemo(
    () => new Set(state.chats.filter((c) => threadsOf(state, c.id).some((t) => t.waiting_for_user)).map((c) => c.id)),
    [state],
  );

  const visible = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return state.chats;
    return state.chats.filter(
      (c) => c.title.toLowerCase().includes(q) || threadsOf(state, c.id).some((t) => t.title.toLowerCase().includes(q)),
    );
  }, [state, query]);

  // "/" puts the cursor in the filter, as long as the user is not typing elsewhere.
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== '/' || isTyping(e) || e.metaKey || e.ctrlKey || e.altKey || palette.open) return;
      e.preventDefault();
      filterRef.current?.focus();
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, []);

  // There is no service-wide server to switch to: each thread names its own, and the default
  // a new thread starts on is set on the Model page. The sidebar only says which that is.
  const providers = state.providers;
  const fallback = providers?.providers.find((p) => p.name === providers.default);

  return (
    <aside className="sidebar">
      <div className="sidebar-top">
        <button type="button" className="brand" onClick={() => navigate('/')} data-tip="Home">
          <span className="brand-mark">◆</span>
          <span>chat</span>
        </button>
        <div className="sidebar-tools">
          <button type="button" className="jump-btn" onClick={palette.show} data-tip="Jump to… (⌘K)">
            <Search size={13} />
            <kbd>⌘K</kbd>
          </button>
          <button
            type="button"
            className="icon-btn icon-btn-m"
            onClick={() => navigate('/admin')}
            data-tip="Admin: prompts, model, keys"
            aria-label="Admin"
          >
            <SettingsIcon size={15} />
          </button>
        </div>
      </div>

      <div className="sidebar-actions">
        <Button variant="primary" className="wide" icon={<Plus size={15} />} onClick={() => void startChat(state.prompts[0]?.id)}>
          New chat
        </Button>
        <div className="filter">
          <Search size={13} />
          <input
            ref={filterRef}
            className="filter-input"
            placeholder="Filter"
            spellCheck={false}
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Escape') {
                setQuery('');
                filterRef.current?.blur();
              }
            }}
          />
          {query ? (
            <button type="button" className="filter-clear" onClick={() => setQuery('')} aria-label="Clear filter">
              <X size={12} />
            </button>
          ) : (
            <kbd>/</kbd>
          )}
        </div>
      </div>

      <nav className="sidebar-list" aria-label="Chats">
        <section className="side-section" aria-label="Chats">
          <h3 className="side-heading">
            chats <span className="side-count">{state.chats.length}</span>
          </h3>
          {visible.map((chat) => (
            <ChatGroup
              key={chat.id}
              chat={chat}
              state={state}
              open={expanded[chat.id] ?? (chat.id === activeChat || needsYou.has(chat.id))}
              active={chat.id === activeChat && page === 'c'}
              activeThread={activeThread}
              onToggle={() => {
                setExpanded((e) => ({ ...e, [chat.id]: !(e[chat.id] ?? chat.id === activeChat) }));
                navigate(`/c/${chat.id}`);
              }}
            />
          ))}
          {visible.length === 0 && (
            <div className="side-empty">{query ? 'Nothing matches.' : state.ready ? 'No chats yet.' : 'Loading…'}</div>
          )}
        </section>
      </nav>

      <div className="sidebar-foot">
        <button
          type="button"
          className={cx('foot-link', page === 'jobs' && 'active')}
          data-tip="Scheduled injections"
          onClick={() => navigate('/jobs')}
        >
          <CalendarClock size={15} />
          <span className="num">{Object.keys(state.jobs).length}</span>
        </button>
        <Menu
          label="Model provider"
          align="left"
          drop="up"
          summary={
            <span className={cx('provider', !fallback && 'offl')}>
              <Cpu size={14} />
              <span className="provider-model ellipsis">{fallback?.name ?? 'no provider'}</span>
            </span>
          }
        >
          <div className="menu-title">Model provider</div>
          <div className="menu-note">What a new thread starts on.</div>
          {(providers?.providers ?? []).map((p) => (
            <div key={p.name} className={cx('menu-item', p.name === providers?.default && 'current')}>
              <span className="opt-mark">{p.name === providers?.default && <Check size={12} />}</span>
              <span className="opt-text">
                <span className="opt-title">{p.name}</span>
                <span className="opt-desc mono">{p.model}</span>
              </span>
            </div>
          ))}
          {(providers?.providers.length ?? 0) === 0 && <div className="menu-note">No providers yet — add one under Model…</div>}
          <div className="menu-sep" />
          <button type="button" className="menu-item" onClick={() => navigate('/admin/model')}>
            <Cpu size={14} /> Model…
          </button>
          <button type="button" className="menu-item" onClick={onHelp}>
            <Keyboard size={14} /> Keyboard shortcuts
          </button>
        </Menu>
        <FreshnessChip />
      </div>
    </aside>
  );
}
