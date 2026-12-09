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
// The drawer starts where the stylesheet takes the rail off-canvas. They are one decision seen
// from two sides, and a `narrow()` that disagreed with the CSS left the rail drawn as a drawer
// while `toggleSidebar` collapsed the desktop one instead.
const NARROW = '(max-width: 1100px)';

const clamp = (px: number) => Math.min(Math.max(px, SIDEBAR_MIN), SIDEBAR_MAX);

let open = localStorage.getItem(OPEN) !== 'false';
let width = clamp(Number(localStorage.getItem(WIDTH)) || SIDEBAR_DEFAULT);
// The drawer is a phone's rail. It is in the store because a phone's bottom bar has to know
// whether it is showing, and a class on <html> is not something React can subscribe to.
let drawer = false;
// One object per state: the store's snapshot must not change identity between reads.
let snapshot = { open, width, drawer };
const listeners = new Set<() => void>();

function apply() {
  const root = document.documentElement;
  root.dataset.sidebar = open ? 'open' : 'closed';
  root.style.setProperty('--sidebar', `${width}px`);
  root.classList.toggle('sidebar-open', drawer);
  snapshot = { open, width, drawer };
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

export function useSidebar(): { open: boolean; width: number; drawer: boolean } {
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
    drawer = !drawer;
    apply();
    return;
  }
  open = !open;
  localStorage.setItem(OPEN, String(open));
  apply();
}

/** A new screen closes the drawer, the way it used to close the class by hand. */
export function closeDrawer() {
  if (!drawer) return;
  drawer = false;
  apply();
}

/** A drag along the edge; narrower than the least, it collapses. Returns false once it did. */
/** Whether the drawer is showing, which on a wide screen it never is. */
export function drawerOpen(): boolean {
  return drawer && narrow();
}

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
