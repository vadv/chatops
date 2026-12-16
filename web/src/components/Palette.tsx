// ⌘K: jump to any thread or chat, or do something, without reaching for the mouse.

import {
  Archive,
  ArchiveRestore,
  Bell,
  Cpu,
  Download,
  Eye,
  EyeOff,
  CalendarClock,
  Container,
  Folder,
  HardDrive,
  Home,
  KeyRound,
  Link as LinkIcon,
  MessageSquare,
  Pause,
  Play,
  Plus,
  Lock,
  Search,
  Sparkles,
  Square,
  Terminal,
  Unlock,
} from 'lucide-react';
import {
  Fragment,
  useEffect,
  useMemo,
  useRef,
  useState,
  useSyncExternalStore,
  type KeyboardEvent as ReactKeyboardEvent,
  type ReactNode,
} from 'react';
import { copyLink, exportThread, startChat, startThread, stopThread, toggleChatMode, toggleThreadClosed } from '../lib/actions';
import { cx } from '../lib/cx';
import { fuzzy, pieces } from '../lib/fuzzy';
import { PREF_THINKING } from '../lib/keys';
import { prefs, usePref } from '../lib/prefs';
import { reasoningLabel, reasoningLimit, reasoningOptions, type ReasoningLimit } from '../lib/reasoning';
import { wordsOf } from '../lib/searchWords';
import { navigate, useRoute } from '../lib/router';
import { allThreads, useStoreState, type State } from '../lib/store';
import { openDock } from '../lib/terminals';
import { openRail } from '../lib/rail';
import { openNewInjection } from './injections/Injections';
import { runJob, toggleJob } from './injections/JobCard';

type Group = 'Actions' | 'Threads' | 'Chats' | 'Settings';

interface Item {
  id: string;
  group: Group;
  label: string;
  hint?: string;
  keywords?: string;
  icon: ReactNode;
  run: () => void;
  /** Shown before anything is typed. */
  top: boolean;
}

interface Hit {
  item: Item;
  score: number;
  hits: number[];
}

// ---- open/close ----------------------------------------------------------------------

let open = false;
/** What the opener had already typed: the rail's field and the palette are one search. */
let seed = '';
const listeners = new Set<() => void>();

const emit = () => {
  for (const l of listeners) l();
};

export const palette = {
  get open() {
    return open;
  },
  show(asked = '') {
    seed = asked;
    open = true;
    emit();
  },
  hide() {
    open = false;
    emit();
  },
  toggle() {
    open = !open;
    emit();
  },
};

function usePaletteOpen(): boolean {
  return useSyncExternalStore(
    (fn) => {
      listeners.add(fn);
      return () => {
        listeners.delete(fn);
      };
    },
    () => open,
    () => open,
  );
}

// ---- items ---------------------------------------------------------------------------

function buildItems(state: State, path: string, limit: ReasoningLimit): Item[] {
  const [, page, id] = path.split('?')[0].split('/');
  const thread = id ? (page === 't' ? state.threads[id] : undefined) : undefined;
  const chatId = page === 'c' ? id : thread?.chat;
  const chat = chatId ? state.chats.find((c) => c.id === chatId) : undefined;
  const chatTitle = (wanted: string) => state.chats.find((c) => c.id === wanted)?.title ?? 'chat';
  const go = (to: string) => () => navigate(to);

  const items: Item[] = [
    {
      id: 'new-chat',
      group: 'Actions',
      label: 'New chat',
      hint: 'a chat with one fresh thread',
      icon: <Plus size={15} />,
      run: () => void startChat(state.prompts[0]?.id),
      top: true,
    },
  ];
  if (chatId) {
    items.push({
      id: 'new-thread',
      group: 'Actions',
      label: 'New thread in this chat',
      icon: <Plus size={15} />,
      run: () => void startThread(chatId),
      top: true,
    });
  }
  if (chat) {
    const toAct = chat.mode !== 'act';
    items.push({
      id: 'mode',
      group: 'Actions',
      label: toAct ? 'Switch this chat to act mode' : 'Back to plan mode',
      hint: toAct ? 'tools on' : 'read-only',
      keywords: 'mode plan act tools access permission grant write',
      icon: toAct ? <Unlock size={15} /> : <Lock size={15} />,
      run: () => void toggleChatMode(chat),
      top: true,
    });
  }
  if (thread) {
    items.push({
      id: 'inject',
      group: 'Actions',
      label: 'Schedule an injection into this thread',
      keywords: 'inject schedule cron timer job recurring background',
      icon: <CalendarClock size={15} />,
      run: () => openNewInjection(),
      top: true,
    });
    items.push(
      {
        id: 'files',
        group: 'Actions',
        label: 'Files of this chat',
        hint: 'the workspace, in the left column',
        keywords: 'files workspace tree documents memory scripts',
        icon: <Folder size={15} />,
        run: () => openRail(thread.chat, 'files'),
        top: true,
      },
      {
        id: 'secrets',
        group: 'Actions',
        label: 'Secrets of this chat',
        keywords: 'secrets keys env credentials',
        icon: <KeyRound size={15} />,
        run: () => openRail(thread.chat, 'secrets'),
        top: true,
      },
      {
        id: 'containers',
        group: 'Actions',
        label: 'Containers of this chat',
        keywords: 'containers docker engine',
        icon: <Container size={15} />,
        run: () => openRail(thread.chat, 'containers'),
        top: true,
      },
      {
        id: 'terminals',
        group: 'Actions',
        label: 'Show the terminals',
        hint: 'the shells of this chat, in a dock below',
        keywords: 'terminal shell dock console',
        icon: <Terminal size={15} />,
        run: () => void openDock(thread.chat),
        top: true,
      },
    );
    if (thread.status === 'running') {
      items.push({
        id: 'stop',
        group: 'Actions',
        label: 'Stop the running turn',
        keywords: 'stop cancel halt abort',
        icon: <Square size={14} />,
        run: () => void stopThread(thread.id),
        top: true,
      });
    }
    items.push(
      {
        id: 'export',
        group: 'Actions',
        label: 'Export thread as Markdown',
        keywords: 'export download md file save',
        icon: <Download size={15} />,
        run: () => void exportThread(thread.id, thread.title),
        top: true,
      },
      {
        id: 'close',
        group: 'Actions',
        label: thread.status === 'closed' ? 'Reopen thread' : 'Close thread',
        keywords: 'close reopen archive finish done',
        icon: thread.status === 'closed' ? <ArchiveRestore size={15} /> : <Archive size={15} />,
        run: () => void toggleThreadClosed(thread),
        top: true,
      },
      {
        id: 'link',
        group: 'Actions',
        label: 'Copy link to thread',
        keywords: 'copy link url share',
        icon: <LinkIcon size={15} />,
        run: () => void copyLink(thread.id),
        top: true,
      },
    );
  }
  for (const n of reasoningOptions) {
    items.push({
      id: 'thinking-' + n,
      group: 'Actions',
      label: 'Live reasoning: ' + reasoningLabel(n),
      hint: n === limit ? 'Current' : undefined,
      keywords: 'thinking reasoning show hide',
      icon: n === 0 ? <EyeOff size={15} /> : <Eye size={15} />,
      run: () => prefs.set(PREF_THINKING, n),
      top: n === (limit === 0 ? 3 : 0),
    });
  }
  items.push(
    { id: 'home', group: 'Actions', label: 'Go home', icon: <Home size={15} />, run: go('/'), top: true },
    {
      id: 'admin-prompts',
      group: 'Actions',
      label: 'Admin: system prompts',
      keywords: 'admin prompts system library',
      icon: <Sparkles size={15} />,
      run: go('/admin/prompts'),
      top: true,
    },
    {
      id: 'admin-model',
      group: 'Actions',
      label: 'Admin: model server',
      keywords: 'admin model endpoint llm provider settings context',
      icon: <Cpu size={15} />,
      run: go('/admin/model'),
      top: true,
    },
    {
      id: 'admin-keys',
      group: 'Actions',
      label: 'Admin: access keys',
      keywords: 'admin keys access tokens security',
      icon: <KeyRound size={15} />,
      run: go('/admin/keys'),
      top: true,
    },
  );

  Object.values(state.jobs)
    .slice(0, 8)
    .forEach((job) => {
      items.push(
        {
          id: `job-run:${job.id}`,
          group: 'Actions',
          label: `Run “${job.name}” now`,
          keywords: `inject schedule cron ${job.thread_title}`,
          icon: <Play size={14} />,
          run: () => void runJob(job),
          top: false,
        },
        {
          id: `job-toggle:${job.id}`,
          group: 'Actions',
          label: job.enabled ? `Pause “${job.name}”` : `Switch “${job.name}” back on`,
          keywords: `inject schedule cron pause resume ${job.thread_title}`,
          icon: job.enabled ? <Pause size={14} /> : <Play size={14} />,
          run: () => void toggleJob(job),
          top: false,
        },
      );
    });
  allThreads(state.threads)
    .slice(0, 80)
    .forEach((t, i) => {
      items.push({
        id: `t:${t.id}`,
        group: 'Threads',
        label: t.title || 'Untitled thread',
        hint: chatTitle(t.chat),
        keywords: chatTitle(t.chat),
        icon: <MessageSquare size={14} />,
        run: go(`/t/${t.id}`),
        top: i < 6 || t.status === 'running',
      });
    });
  for (const c of state.chats) {
    items.push({
      id: `c:${c.id}`,
      group: 'Chats',
      label: c.title || 'Untitled chat',
      hint: `${Object.values(state.threads).filter((t) => t.chat === c.id).length} threads`,
      icon: <Folder size={14} />,
      run: go(`/c/${c.id}`),
      top: false,
    });
  }
  return items;
}

// ---- settings (§9.4) ---------------------------------------------------------------------

function buildSettings(state: State, path: string): Item[] {
  const [, page, id] = path.split('?')[0].split('/');
  const thread = id && page === 't' ? state.threads[id] : undefined;
  const chatId = page === 'c' ? id : thread?.chat;
  const chat = chatId ? state.chats.find((c) => c.id === chatId) : undefined;

  const out: Item[] = [
    {
      id: 'set-model',
      keywords: wordsOf('set-model'),
      group: 'Settings',
      top: false,
      label: 'Model server',
      hint: `Admin › Models · ${state.providers?.providers.length ?? 0} saved`,
      icon: <Cpu size={15} />,
      run: () => navigate('/admin/model'),
    },
    {
      id: 'set-prompts',
      keywords: wordsOf('set-prompts'),
      group: 'Settings',
      top: false,
      label: 'System prompts',
      hint: `Admin › Prompts · ${state.prompts.length} saved`,
      icon: <Sparkles size={15} />,
      run: () => navigate('/admin/prompts'),
    },
    {
      id: 'set-keys',
      keywords: wordsOf('set-keys'),
      group: 'Settings',
      top: false,
      label: 'Access keys',
      hint: 'Admin › Keys',
      icon: <KeyRound size={15} />,
      run: () => navigate('/admin/keys'),
    },
    {
      id: 'set-secrets',
      keywords: wordsOf('set-secrets'),
      group: 'Settings',
      top: false,
      label: 'Secrets',
      hint: 'Admin › Secrets',
      icon: <Sparkles size={15} />,
      run: () => navigate('/admin/secrets'),
    },
    {
      id: 'set-storage',
      keywords: wordsOf('set-storage'),
      group: 'Settings',
      top: false,
      label: 'Storage',
      hint: 'Admin › Storage',
      icon: <HardDrive size={15} />,
      run: () => navigate('/admin/storage'),
    },
    {
      id: 'set-notifications',
      keywords: wordsOf('set-notifications'),
      group: 'Settings',
      top: false,
      label: 'Notifications',
      hint: 'Admin › Notifications · this browser',
      icon: <Bell size={15} />,
      run: () => navigate('/admin/notifications'),
    },
    {
      id: 'set-appearance',
      keywords: wordsOf('set-appearance'),
      group: 'Settings',
      top: false,
      label: 'Appearance',
      hint: 'Admin › Appearance · this browser',
      icon: <Home size={15} />,
      run: () => navigate('/admin/appearance'),
    },
  ];

  // The chat's own settings only exist inside a chat, so they are offered only where they can be
  // opened — otherwise the result leads somewhere with nothing to configure.
  if (chat) {
    out.unshift(
      {
        id: 'set-prompt',
        keywords: wordsOf('set-prompt'),
        group: 'Settings',
        top: false,
        label: 'Addition to the prompt',
        hint: `${chat.title || 'Chat'} › Agent`,
        icon: <Sparkles size={15} />,
        run: () => navigate(`/c/${chat.id}/settings`),
      },
      {
        id: 'set-mode',
        keywords: wordsOf('set-mode'),
        group: 'Settings',
        top: false,
        label: 'Mode and tools',
        hint: `${chat.title || 'Chat'} › Mode and tools`,
        icon: <Cpu size={15} />,
        run: () => navigate(`/c/${chat.id}/settings`),
      },
    );
  }

  return out;
}

function search(items: Item[], query: string): Hit[] {
  const q = query.trim();
  if (!q) return items.filter((i) => i.top).map((item) => ({ item, score: 0, hits: [] }));
  const out: Hit[] = [];
  for (const item of items) {
    const onLabel = fuzzy(q, item.label);
    const onKeys = item.keywords ? fuzzy(q, item.keywords) : null;
    const onHint = item.hint ? fuzzy(q, item.hint) : null;
    if (!onLabel && !onKeys && !onHint) continue;
    const best = Math.max(onLabel?.score ?? 0, onKeys?.score ?? 0, (onHint?.score ?? 0) * 0.8);
    out.push({ item, score: best, hits: onLabel?.hits ?? [] });
  }
  return out.sort((a, b) => b.score - a.score);
}

function highlight(text: string, hits: number[]) {
  return pieces(text, hits).map((p, i) => (p.hit ? <mark key={i}>{p.text}</mark> : <span key={i}>{p.text}</span>));
}

// ---- component -----------------------------------------------------------------------

export function Palette() {
  const isOpen = usePaletteOpen();
  const state = useStoreState();
  const route = useRoute();
  const [preference] = usePref<unknown>(PREF_THINKING, 3);
  const limit = reasoningLimit(preference);
  const [query, setQuery] = useState(seed);
  const [active, setActive] = useState(0);
  const inputRef = useRef<HTMLInputElement>(null);
  const listRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!isOpen) return;
    setQuery('');
    setActive(0);
    requestAnimationFrame(() => inputRef.current?.focus());
  }, [isOpen]);

  const items = useMemo(() => [...buildItems(state, route.path, limit), ...buildSettings(state, route.path)], [state, route.path, limit]);
  const results = useMemo(() => search(items, query), [items, query]);
  useEffect(() => {
    setActive(0);
  }, [query]);

  useEffect(() => {
    listRef.current?.querySelector('[data-active="true"]')?.scrollIntoView({ block: 'nearest' });
  }, [active]);

  if (!isOpen) return null;

  const run = (item: Item) => {
    palette.hide();
    item.run();
  };

  const onKey = (e: ReactKeyboardEvent<HTMLInputElement>) => {
    if (e.key === 'ArrowDown') {
      e.preventDefault();
      setActive((i) => (results.length ? (i + 1) % results.length : 0));
    } else if (e.key === 'ArrowUp') {
      e.preventDefault();
      setActive((i) => (results.length ? (i - 1 + results.length) % results.length : 0));
    } else if (e.key === 'Enter') {
      e.preventDefault();
      const hit = results[active];
      if (hit) run(hit.item);
    } else if (e.key === 'Escape') {
      e.preventDefault();
      palette.hide();
    }
  };

  return (
    <div
      className="palette-layer"
      onPointerDown={(e) => {
        if (e.target === e.currentTarget) palette.hide();
      }}
    >
      <div className="palette" role="dialog" aria-label="Jump to">
        <div className="palette-input">
          <Search size={16} />
          <input
            ref={inputRef}
            value={query}
            spellCheck={false}
            placeholder="Jump to a thread or chat, or type a command…"
            onChange={(e) => setQuery(e.target.value)}
            onKeyDown={onKey}
          />
          <kbd>esc</kbd>
        </div>
        <div className="palette-list" ref={listRef} role="listbox">
          {results.length === 0 && <div className="palette-empty">Nothing matches “{query}”.</div>}
          {results.map((r, i) => (
            <Fragment key={r.item.id}>
              {i === 0 || results[i - 1].item.group !== r.item.group ? <div className="palette-group">{r.item.group}</div> : null}
              <button
                type="button"
                role="option"
                aria-selected={i === active}
                data-active={i === active}
                className={cx('palette-item', i === active && 'active')}
                onMouseEnter={() => setActive(i)}
                onClick={() => run(r.item)}
              >
                <span className="palette-icon">{r.item.icon}</span>
                <span className="palette-label">{highlight(r.item.label, r.hits)}</span>
                {r.item.hint && <span className="palette-hint ellipsis">{r.item.hint}</span>}
              </button>
            </Fragment>
          ))}
        </div>
        <footer className="palette-foot">
          <span>
            <kbd>↑</kbd>
            <kbd>↓</kbd> move
          </span>
          <span>
            <kbd>↵</kbd> run
          </span>
          <span>
            <kbd>esc</kbd> close
          </span>
        </footer>
      </div>
    </div>
  );
}
