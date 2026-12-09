// The sidebar: open or collapsed, as wide as it was dragged, both kept in the browser.

import { renderHook } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import { mockMedia } from '../test/media';
import {
  SIDEBAR_DEFAULT,
  SIDEBAR_MAX,
  SIDEBAR_MIN,
  closeDrawer,
  dragSidebar,
  drawerOpen,
  sidebarWidthNow,
  startSidebar,
  toggleSidebar,
  useSidebar,
} from './shell';

/** The stylesheet pins the rail at `(min-width: 1100px)`: narrow is that query not matching. */
const narrow = (yes: boolean) => {
  window.matchMedia = mockMedia((query) => (query.includes('min-width') ? !yes : yes)) as unknown as typeof window.matchMedia;
};

afterEach(() => {
  localStorage.clear();
  // The store is module-level, so a drawer left open by one test would be the next one's
  // starting point — and `toggleSidebar` would close it instead of opening it.
  closeDrawer();
  narrow(false);
});

describe('the sidebar', () => {
  it('is open at its default width until told otherwise', () => {
    startSidebar();
    expect(document.documentElement.dataset.sidebar).toBe('open');
    expect(sidebarWidthNow()).toBe(SIDEBAR_DEFAULT);
    expect(document.documentElement.style.getPropertyValue('--sidebar')).toBe(`${SIDEBAR_DEFAULT}px`);
  });

  it('collapses and comes back, and remembers which', () => {
    startSidebar();
    toggleSidebar();
    expect(document.documentElement.dataset.sidebar).toBe('closed');
    expect(localStorage.getItem('chat.sidebarOpen')).toBe('false');
    toggleSidebar();
    expect(document.documentElement.dataset.sidebar).toBe('open');
    expect(localStorage.getItem('chat.sidebarOpen')).toBe('true');
  });

  it('takes the width it is dragged to, within bounds, and keeps it', () => {
    startSidebar();
    expect(dragSidebar(410)).toBe(true);
    expect(sidebarWidthNow()).toBe(410);
    expect(localStorage.getItem('chat.sidebarWidth')).toBe('410');
    dragSidebar(900);
    expect(sidebarWidthNow()).toBe(SIDEBAR_MAX);
    dragSidebar(SIDEBAR_MIN - 1);
    expect(sidebarWidthNow()).toBe(SIDEBAR_MIN);
  });

  it('gives up when dragged narrower than the least', () => {
    startSidebar();
    toggleSidebar();
    toggleSidebar();
    expect(document.documentElement.dataset.sidebar).toBe('open');
    const before = sidebarWidthNow();
    expect(dragSidebar(120)).toBe(false);
    expect(document.documentElement.dataset.sidebar).toBe('closed');
    // And does not forget the width it had.
    toggleSidebar();
    expect(sidebarWidthNow()).toBe(before);
  });

  it('is a drawer on a narrow screen: the class moves, not the column', () => {
    narrow(true);
    startSidebar();
    toggleSidebar();
    expect(document.documentElement.classList.contains('sidebar-open')).toBe(true);
    expect(document.documentElement.dataset.sidebar).toBe('open');
    expect(localStorage.getItem('chat.sidebarOpen')).toBeNull();
  });

  it('reads the same through the hook', () => {
    startSidebar();
    const { result } = renderHook(() => useSidebar());
    expect(result.current).toEqual({ open: true, width: sidebarWidthNow(), drawer: false });
  });
  it('keeps the drawer out of the desktop state, and says when it is showing', () => {
    narrow(true);
    startSidebar();
    expect(drawerOpen()).toBe(false);
    toggleSidebar();
    expect(drawerOpen()).toBe(true);
    closeDrawer();
    expect(drawerOpen()).toBe(false);
    // A wide screen never has a drawer, whatever the flag says.
    narrow(false);
    expect(drawerOpen()).toBe(false);
  });
  it('draws the drawer where the stylesheet does, and not somewhere else', () => {
    // `.sidebar` goes off-canvas below 1100, where the stylesheet's `(min-width: 1100px)` stops
    // matching. If `narrow()` disagreed, a rail the CSS was already hiding as a drawer would be
    // toggled as the desktop column instead — and nothing would move.
    const seen: string[] = [];
    window.matchMedia = mockMedia((q) => {
      seen.push(q);
      return !q.includes('min-width: 1100px');
    }) as unknown as typeof window.matchMedia;
    startSidebar();
    toggleSidebar();
    expect(document.documentElement.classList.contains('sidebar-open')).toBe(true);
    expect(localStorage.getItem('chat.sidebarOpen')).toBeNull();
    // The same words as the stylesheet, read from the one place that holds them.
    expect(seen).toEqual(['(min-width: 1100px)']);
  });
});
