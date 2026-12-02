// The sidebar: open or collapsed, and how wide — both kept in the browser. On a narrow
// screen the sidebar is a drawer instead (see shell.css) and none of this applies.

import { useSyncExternalStore } from 'react';

export const SIDEBAR_DEFAULT = 292;
export const SIDEBAR_MIN = 200;
export const SIDEBAR_MAX = 520;
/** Dragged narrower than this, the sidebar gives up and collapses. */
const COLLAPSE_BELOW = 150;

const OPEN = 'chat.sidebarOpen';
const WIDTH = 'chat.sidebarWidth';
const NARROW = '(max-width: 900px)';

const clamp = (px: number) => Math.min(Math.max(px, SIDEBAR_MIN), SIDEBAR_MAX);

let open = localStorage.getItem(OPEN) !== 'false';
let width = clamp(Number(localStorage.getItem(WIDTH)) || SIDEBAR_DEFAULT);
// One object per state: the store's snapshot must not change identity between reads.
let snapshot = { open, width };
const listeners = new Set<() => void>();

function apply() {
  const root = document.documentElement;
  root.dataset.sidebar = open ? 'open' : 'closed';
  root.style.setProperty('--sidebar', `${width}px`);
  snapshot = { open, width };
  for (const l of listeners) l();
}

/** Once, before the first paint: the sidebar as it was left. */
export function startSidebar() {
  apply();
}

export function narrow(): boolean {
  return window.matchMedia(NARROW).matches;
}

export function sidebarWidthNow(): number {
  return width;
}

export function useSidebar(): { open: boolean; width: number } {
  return useSyncExternalStore(
    (fn) => {
      listeners.add(fn);
      return () => {
        listeners.delete(fn);
      };
    },
    () => snapshot,
    () => snapshot,
  );
}

/** Collapse or bring back — on a narrow screen, open or close the drawer. */
export function toggleSidebar() {
  if (narrow()) {
    document.documentElement.classList.toggle('sidebar-open');
    return;
  }
  open = !open;
  localStorage.setItem(OPEN, String(open));
  apply();
}

/** A drag along the edge; narrower than the least, it collapses. Returns false once it did. */
export function dragSidebar(to: number): boolean {
  if (to < COLLAPSE_BELOW) {
    if (open) toggleSidebar();
    return false;
  }
  width = clamp(to);
  localStorage.setItem(WIDTH, String(width));
  apply();
  return true;
}
