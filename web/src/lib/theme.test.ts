// The scheme in force: the system's by default, the user's when they pick one, and
// everyone who draws hears when it changes.

import { afterEach, describe, expect, it, vi } from 'vitest';
import { mockMedia } from '../test/media';
import { onSchemeChange, setThemeChoice, startTheme, themeChoice } from './theme';

const system = (dark: boolean) => {
  window.matchMedia = mockMedia((query) => query.includes('dark') && dark) as unknown as typeof window.matchMedia;
};

afterEach(() => {
  localStorage.clear();
  delete document.documentElement.dataset.theme;
});

describe('the theme', () => {
  it('follows the system when nothing is chosen', () => {
    system(true);
    startTheme();
    expect(document.documentElement.dataset.theme).toBe('dark');
    expect(themeChoice()).toBe('system');
    expect(localStorage.getItem('chat.theme')).toBeNull();
    system(false);
    startTheme();
    expect(document.documentElement.dataset.theme).toBe('light');
  });

  it('keeps the choice, and drops it when back to the system', () => {
    system(true);
    startTheme();
    setThemeChoice('light');
    expect(document.documentElement.dataset.theme).toBe('light');
    expect(localStorage.getItem('chat.theme')).toBe('light');
    setThemeChoice('system');
    expect(document.documentElement.dataset.theme).toBe('dark');
    expect(localStorage.getItem('chat.theme')).toBeNull();
  });

  it('tells those who draw when the scheme changes, and stops when they unsubscribe', () => {
    system(true);
    startTheme();
    const heard = vi.fn();
    const off = onSchemeChange(heard);
    setThemeChoice('light');
    expect(heard).toHaveBeenCalledWith('light');
    off();
    setThemeChoice('dark');
    expect(heard).toHaveBeenCalledTimes(1);
  });
});
