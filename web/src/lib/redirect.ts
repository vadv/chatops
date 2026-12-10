// Where an old address lands now (§15). Two surfaces were deleted: the chat page with its six
// tabs and the drawer of the chat's files. Bookmarks and shared links still name them, so they
// are answered rather than 404'd — with a `replace`, so Back leaves this screen and not the
// redirect that led here.

import { useEffect } from 'react';
import { navigate, useRoute } from './router';

/**
 * Where `/c/:id` and its old `?tab=` links go.
 *
 * A chat is a folder of sessions, so opening one means opening the session the operator was
 * last in — not choosing. `tools` and `containers` were configuration pages and are answered
 * with the settings sheet; `workspace` and `secrets` are things the rail lists, and the rail is
 * what `/c/:id` now shows through.
 */
export function chatRedirect(path: string[], search: URLSearchParams, last: string | null): string | null {
  const [page, id, extra] = path;
  if (page !== 'c' || !id) return null;
  if (extra === 'settings') return null; // already where it belongs

  const tab = search.get('tab');
  if (tab !== null) {
    if (tab === 'settings' || tab === 'tools' || tab === 'secrets') return `/c/${id}/settings`;
    if (tab === 'threads' || tab === 'workspace' || tab === 'containers') return last ? `/t/${last}` : `/c/${id}/settings`;
    return `/c/${id}/settings`; // a tab that never existed: the sheet is the safest answer
  }
  return last ? `/t/${last}` : null;
}

/** Rewrites an old address once the store knows which thread was last. */
export function useChatRedirect(last: string | null): void {
  const { parts, params } = useRoute();
  const to = chatRedirect(parts, params, last);
  useEffect(() => {
    if (to) navigate(to, true);
  }, [to]);
}
