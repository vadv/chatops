// The sidebar: open or collapsed, as wide as it was dragged, both kept in the browser.

import { renderHook } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import { mockMedia } from '../test/media';
import { SIDEBAR_DEFAULT, SIDEBAR_MAX, SIDEBAR_MIN, dragSidebar, sidebarWidthNow, startSidebar, toggleSidebar, useSidebar } from './shell';

const narrow = (yes: boolean) => {
  window.matchMedia = mockMedia((query) => yes && query.includes('max-width')) as unknown as typeof window.matchMedia;
};

afterEach(() => {
  localStorage.clear();
  document.documentElement.classList.remove('sidebar-open');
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
    expect(result.current).toEqual({ open: true, width: sidebarWidthNow() });
  });
});
