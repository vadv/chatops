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
