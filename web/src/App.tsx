import { useCallback, useEffect, useState } from 'react';
import { Admin } from './components/admin/Admin';
import { ChatSettings } from './components/ChatSettings';
import { Home } from './components/Home';
import { JobsPage } from './components/injections/JobsPage';
import { KeyGate } from './components/KeyGate';
import { Palette, palette } from './components/Palette';
import { ShortcutsDialog } from './components/ShortcutsDialog';
import { Sidebar } from './components/Sidebar';
import { Toasts } from './components/Toasts';
import { ThreadView } from './components/ThreadView';
import { TabBar } from './components/shell/TabBar';
import { ConfirmHost, Empty, Spinner, TextPromptHost, Tooltips } from './components/ui';
import { ApiError, key } from './lib/api';
import { toggleChatMode } from './lib/actions';
import { commandKey, isTyping } from './lib/dom';
import { faviconActivity } from './lib/favicon';
import { originThreadId, routeFromServiceWorker, useRoute } from './lib/router';
import { openStream } from './lib/sse';
import { closeDrawer, dragSidebar, narrow, sidebarWidthNow, toggleSidebar, useSidebar } from './lib/shell';
import { useChatRedirect } from './lib/redirect';
import { lastActiveThread, runningThreads, store, useStoreState } from './lib/store';

type Boot = 'loading' | 'need-key' | 'error' | 'ready';

export default function App() {
  const route = useRoute();
  const state = useStoreState();
  const [boot, setBoot] = useState<Boot>('loading');
  const [error, setError] = useState<string | null>(null);
  const [help, setHelp] = useState(false);
  const [page, id] = route.parts;

  const load = useCallback(async () => {
    setBoot('loading');
    try {
      await store.load();
      setBoot('ready');
    } catch (err) {
      if (err instanceof ApiError && err.status === 401) setBoot('need-key');
      else {
        setError(err instanceof Error ? err.message : String(err));
        setBoot('error');
      }
    }
  }, []);

  useEffect(() => {
    void load();
  }, [load]);

  // Any request may find out that the key is no longer good.
  useEffect(() => {
    const unauthorized = () => {
      key.set(null);
      setBoot('need-key');
    };
    window.addEventListener('chat:unauthorized', unauthorized);
    return () => window.removeEventListener('chat:unauthorized', unauthorized);
  }, []);

  // A notification click asks this window to go somewhere. The worker cannot navigate a window
  // it does not control, and in an installed app `openWindow` raises an already-open window
  // without changing its route — so the window does the routing itself.
  useEffect(() => routeFromServiceWorker(navigator.serviceWorker), []);

  // Service-wide changes, for as long as we are let in.
  useEffect(() => {
    if (boot !== 'ready') return;
    return openStream('/events', {
      onEvent: (ev) => store.apply(ev as never),
      onOpen: () => store.streamUp(),
      onFail: () => store.streamDown(),
    });
  }, [boot]);

  // ⌘K jumps, ⌘⇧M flips the chat's mode, ? explains the keyboard.
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (commandKey(e) && e.key.toLowerCase() === 'k') {
        e.preventDefault();
        palette.toggle();
        return;
      }
      if (commandKey(e) && !e.shiftKey && e.key.toLowerCase() === 'b') {
        e.preventDefault();
        toggleSidebar();
        return;
      }
      if (commandKey(e) && e.shiftKey && e.key.toLowerCase() === 'm') {
        e.preventDefault();
        const [where, which] = location.pathname.slice(1).split('/');
        const chatId = where === 'c' ? which : where === 't' ? store.state.threads[which ?? '']?.chat : undefined;
        const chat = chatId ? store.state.chats.find((c) => c.id === chatId) : undefined;
        if (chat) void toggleChatMode(chat);
        return;
      }
      if (e.key === '?' && !isTyping(e) && !e.metaKey && !e.ctrlKey && !e.altKey) setHelp(true);
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, []);

  // A new screen closes the off-canvas sidebar.
  useEffect(() => {
    closeDrawer();
  }, [route.path]);

  // The tab itself says what is running, wherever the user is.
  const running = runningThreads(state);
  const title = running.length
    ? running.length === 1 && running[0].title
      ? `▶ ${running[0].title} · chat`
      : `▶ ${running.length} running · chat`
    : pageTitle(page, id);
  useEffect(() => {
    document.title = title;
  }, [title]);
  useEffect(() => {
    faviconActivity(running.length);
  }, [running.length]);

  // A phone's keyboard shrinks the visual viewport while the layout viewport stays:
  // follow it, so the composer stays above the keyboard.
  useEffect(() => {
    const vv = window.visualViewport;
    if (!vv) return;
    const sync = () => document.documentElement.style.setProperty('--vvh', `${vv.height}px`);
    sync();
    vv.addEventListener('resize', sync);
    vv.addEventListener('scroll', sync);
    // A pane can resize without the visual viewport saying so: the window's own
    // resize resyncs too (the stylesheet's min() with 100dvh is the hard guarantee).
    window.addEventListener('resize', sync);
    return () => {
      vv.removeEventListener('resize', sync);
      vv.removeEventListener('scroll', sync);
      window.removeEventListener('resize', sync);
    };
  }, []);

  // An old `/c/:id` or `?tab=` link is answered with the thread the operator was last in, and
  // the settings sheet is where the chat's configuration lives now.
  const chat = id && state.chats.some((c) => c.id === id) ? id : undefined;
  const last = chat ? lastActiveThread(state, chat) : null;
  useChatRedirect(last);
  const settings = chat && route.parts[2] === 'settings' ? chat : undefined;
  // A sheet opened from a thread keeps that thread mounted under it: the sheet is an overlay,
  // so the thread never unmounts — its scroll and the stream under it survive the trip into
  // settings and back. The origin rides in the pushed entry's state; a direct or legacy entry
  // has none, and then the sheet stands alone, as it always has.
  const fromThread = settings ? originThreadId((history.state as { from?: unknown } | null)?.from) : null;
  const over = fromThread !== null && state.threads[fromThread] !== undefined ? fromThread : null;

  let view;
  if (over !== null) view = <ThreadView id={over} key={over} />;
  else if (settings) view = <ChatSettings id={settings} key={settings} />;
  else if (page === 't' && id) view = <ThreadView id={id} key={id} />;
  else if (page === 'admin') view = <Admin tab={id ?? 'prompts'} />;
  else if (page === 'jobs') view = <JobsPage key="jobs" />;
  else if (page) {
    view = (
      <div className="center-page">
        <Empty icon={null} title="Nothing here">
          <button type="button" className="btn btn-default btn-m" onClick={() => location.assign('/')}>
            Back home
          </button>
        </Empty>
      </div>
    );
  } else view = <Home />;

  return (
    <>
      {boot === 'loading' && (
        <div className="gate">
          <Spinner size={22} />
        </div>
      )}
      {boot === 'need-key' && <KeyGate onDone={() => setBoot('ready')} />}
      {boot === 'error' && (
        <div className="gate">
          <div className="gate-card">
            <h1>The service is unreachable</h1>
            <p className="gate-text">{error}</p>
            <button type="button" className="btn btn-primary btn-m wide" onClick={() => void load()}>
              Try again
            </button>
          </div>
        </div>
      )}
      {boot === 'ready' && (
        <div className="app">
          <Sidebar onHelp={() => setHelp(true)} />
          <SidebarEdge />
          <main className="main">{view}</main>
          {settings !== undefined && over !== null && <ChatSettings id={settings} key={settings} />}
          {/* A thread keeps its composer where the bar would be (§10.1), so the bar is for the
              screens that start somewhere. A sheet over a thread is that thread's screen. */}
          {page !== 't' && over === null && <TabBar page={page} />}
          <button type="button" className="scrim" aria-label="Close menu" onClick={closeDrawer} />
        </div>
      )}
      <Palette />
      <ShortcutsDialog open={help} onClose={() => setHelp(false)} />
      <ConfirmHost />
      <TextPromptHost />
      <Toasts />
      <Tooltips />
    </>
  );
}

function pageTitle(page?: string, id?: string): string {
  if (page === 'admin') return 'Admin · chat';
  if (page === 'jobs') return 'Injections · chat';
  const thread = id ? store.state.threads[id] : undefined;
  if (page === 't' && thread) return `${thread.title || 'Thread'} · chat`;
  const chat = id ? store.state.chats.find((c) => c.id === id) : undefined;
  if (page === 'c' && chat) return `${chat.title || 'Chat'} · chat`;
  return 'chat';
}

/** The sidebar's edge: drag it to resize (narrower than the least, the sidebar gives up),
 *  double-click it to hide. Hidden, the edge stays at the window's side — the way back. */
function SidebarEdge() {
  const { open } = useSidebar();

  const down = (e: React.PointerEvent<HTMLDivElement>) => {
    e.currentTarget.setPointerCapture(e.pointerId);
    e.currentTarget.classList.add('dragging');
    const from = sidebarWidthNow();
    const x0 = e.clientX;
    const move = (ev: PointerEvent) => {
      if (!dragSidebar(from + ev.clientX - x0)) up();
    };
    const up = () => {
      window.removeEventListener('pointermove', move);
      window.removeEventListener('pointerup', up);
      document.querySelector('.sidebar-edge')?.classList.remove('dragging');
    };
    window.addEventListener('pointermove', move);
    window.addEventListener('pointerup', up);
  };

  if (narrow()) return null;
  return (
    <div
      className={`sidebar-edge${open ? '' : ' closed'}`}
      role="separator"
      aria-orientation="vertical"
      aria-label={open ? 'Sidebar edge: drag to resize, double-click to hide' : 'Show the sidebar'}
      data-tip={open ? 'Drag to resize · double-click to hide' : 'Show the sidebar'}
      onPointerDown={open ? down : undefined}
      onDoubleClick={open ? toggleSidebar : undefined}
      onClick={open ? undefined : toggleSidebar}
    />
  );
}
