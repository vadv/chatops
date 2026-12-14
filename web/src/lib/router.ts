// A small history router.
//
// No view transitions, on purpose: their update callback only runs at the next rendering
// opportunity, so in a tab that is not painting the navigation itself would hang.

import { flushSync } from 'react-dom';
import { useEffect, useMemo, useState } from 'react';

const listeners = new Set<(path: string) => void>();

const current = () => location.pathname + location.search;

/** An in-app path: it starts at the root, and is not a protocol-relative one. */
export function isLocalPath(to: unknown): boolean {
  return typeof to === 'string' && to.startsWith('/') && !to.startsWith('//');
}

/**
 * The thread a settings entry was opened from, by its id: the origin rides in the pushed
 * entry's state (`navigate`), and only a `/t/:id` route can name one. Anything else — home,
 * admin, a foreign path, or the nothing a direct or legacy entry remembers — is null.
 */
export function originThreadId(from: unknown): string | null {
  if (typeof from !== 'string' || !isLocalPath(from)) return null;
  const parts = from.split('?')[0].split('/').filter(Boolean);
  return parts[0] === 't' && parts[1] !== undefined ? parts[1] : null;
}

export function navigate(to: string, replace = false) {
  // A settings sheet pushed from inside the app remembers where it was opened from, so
  // closing it can return to the thread it came from. A replace — the legacy redirect — and
  // a direct load remember no origin, and closing falls back to home.
  const settings = to.split('?')[0].endsWith('/settings');
  const state = !replace && settings ? { from: current() } : null;
  history[replace ? 'replaceState' : 'pushState'](state, '', to);
  const path = current();
  // Same tick: the address bar and the screen never disagree.
  flushSync(() => {
    for (const l of listeners) l(path);
  });
}

/** Go where a service worker asks. Used by a notification click, which cannot navigate us. */
export function routeFromServiceWorker(target: ServiceWorkerContainer | undefined): () => void {
  if (!target) return () => {};
  const asked = (event: MessageEvent) => {
    const to = (event.data as { chat_navigate?: unknown } | null)?.chat_navigate;
    if (typeof to === 'string' && to.startsWith('/')) navigate(to);
  };
  target.addEventListener('message', asked as EventListener);
  return () => target.removeEventListener('message', asked as EventListener);
}

export function useRoute() {
  const [path, setPath] = useState(current);

  useEffect(() => {
    listeners.add(setPath);
    const onPop = () => setPath(current());
    window.addEventListener('popstate', onPop);
    return () => {
      listeners.delete(setPath);
      window.removeEventListener('popstate', onPop);
    };
  }, []);

  return useMemo(() => {
    const [pathname, search = ''] = path.split('?');
    return { path, parts: pathname.split('/').filter(Boolean), params: new URLSearchParams(search) };
  }, [path]);
}
