// The scheme in force: the system's by default, the user's when they pick one, and
// everyone who draws hears when it changes. The palette rides along in both schemes.

import { afterEach, describe, expect, it, vi } from 'vitest';
import { mockMedia } from '../test/media';
import { onSchemeChange, paletteInForce, setPalette, setThemeChoice, startTheme, themeChoice } from './theme';

const system = (dark: boolean) => {
  window.matchMedia = mockMedia((query) => query.includes('dark') && dark) as unknown as typeof window.matchMedia;
};

afterEach(() => {
  // The module keeps its state across tests; each one starts from the defaults.
  setThemeChoice('system');
  setPalette('graphite');
  localStorage.clear();
  delete document.documentElement.dataset.theme;
  delete document.documentElement.dataset.palette;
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

  it('is graphite until a palette is chosen, and keeps the choice across schemes', () => {
    system(true);
    startTheme();
    expect(document.documentElement.dataset.palette).toBe('graphite');
    expect(paletteInForce()).toBe('graphite');
    expect(localStorage.getItem('chat.palette')).toBeNull();

    setPalette('warm');
    expect(document.documentElement.dataset.palette).toBe('warm');
    expect(localStorage.getItem('chat.palette')).toBe('warm');
    setThemeChoice('light');
    expect(document.documentElement.dataset.theme).toBe('light');
    expect(document.documentElement.dataset.palette).toBe('warm');

    setPalette('graphite');
    expect(localStorage.getItem('chat.palette')).toBeNull();
  });

  it('tells those who draw when only the palette changes: the tokens did', () => {
    system(true);
    startTheme();
    const heard = vi.fn();
    onSchemeChange(heard);
    setPalette('slate');
    expect(heard).toHaveBeenCalledWith('dark');
  });
});
