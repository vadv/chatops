// A small history router.
//
// No view transitions, on purpose. Their update callback only runs at the next
// rendering opportunity, so in a tab that is not painting (hidden, occluded) the
// navigation itself would hang until it is. The URL and the screen must change
// together, whatever the page is doing.

import { flushSync } from 'react-dom';
import { useEffect, useMemo, useState } from 'react';

const listeners = new Set<(path: string) => void>();

const current = () => location.pathname + location.search;

export function navigate(to: string, replace = false) {
  history[replace ? 'replaceState' : 'pushState'](null, '', to);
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
