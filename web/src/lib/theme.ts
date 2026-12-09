// The look follows the system until the user says otherwise. Two things sit on <html> so
// the stylesheet has one place to switch: `data-theme`, the scheme in force — light or
// dark — and `data-palette`, the family — graphite, warm or slate. Each family comes in
// both schemes, so a choice keeps its character when the system flips.

import { useSyncExternalStore } from 'react';

export type ThemeChoice = 'system' | 'light' | 'dark';
export type Scheme = 'light' | 'dark';
export type Palette = 'graphite' | 'warm' | 'slate';

const THEME_KEY = 'chat.theme';
const PALETTE_KEY = 'chat.palette';
const THEME_ORDER: ReadonlyArray<readonly [ThemeChoice, string]> = [
  ['system', 'System'],
  ['light', 'Light'],
  ['dark', 'Dark'],
];
const PALETTE_ORDER: ReadonlyArray<readonly [Palette, string]> = [
  ['graphite', 'Graphite'],
  ['warm', 'Warm'],
  ['slate', 'Slate'],
];

function readTheme(): ThemeChoice {
  const saved = localStorage.getItem(THEME_KEY);
  return saved === 'light' || saved === 'dark' ? saved : 'system';
}

function readPalette(): Palette {
  const saved = localStorage.getItem(PALETTE_KEY);
  return saved === 'warm' || saved === 'slate' ? saved : 'graphite';
}

let choice: ThemeChoice = readTheme();
let palette: Palette = readPalette();
let scheme: Scheme = 'dark';
let snapshot: { choice: ThemeChoice; palette: Palette; scheme: Scheme } = { choice, palette, scheme };
const listeners = new Set<() => void>();
const emit = () => {
  for (const l of listeners) l();
};

const systemDark = () => window.matchMedia('(prefers-color-scheme: dark)');

/** Put the scheme and the palette on the page, and tell everyone what is in force. */
function apply() {
  scheme = choice === 'system' ? (systemDark().matches ? 'dark' : 'light') : choice;
  document.documentElement.dataset.theme = scheme;
  document.documentElement.dataset.palette = palette;
  // §11: the colour the browser chrome meets is the top bar's, not the page's.
  const meta = document.querySelector<HTMLMetaElement>('meta[name="theme-color"]');
  if (meta) meta.content = getComputedStyle(document.documentElement).getPropertyValue('--bg-1').trim();
  snapshot = { choice, palette, scheme };
  emit();
}

/** Once, before the first paint: no flash of the wrong theme. */
export function startTheme() {
  systemDark().addEventListener('change', apply);
  apply();
}

export function themeChoice(): ThemeChoice {
  return choice;
}

export function schemeInForce(): Scheme {
  return scheme;
}

export function paletteInForce(): Palette {
  return palette;
}

export function setThemeChoice(next: ThemeChoice) {
  choice = next;
  if (next === 'system') localStorage.removeItem(THEME_KEY);
  else localStorage.setItem(THEME_KEY, next);
  apply();
}

export function setPalette(next: Palette) {
  palette = next;
  if (next === 'graphite') localStorage.removeItem(PALETTE_KEY);
  else localStorage.setItem(PALETTE_KEY, next);
  apply();
}

export const THEME_OPTIONS = THEME_ORDER;
export const PALETTE_OPTIONS = PALETTE_ORDER;

/** The theme as it stands; re-renders when any of it changes. */
export function useTheme() {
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

/** Re-run when the look changes — the scheme or the palette: a canvas, a terminal, an icon. */
export function onSchemeChange(fn: (scheme: Scheme) => void): () => void {
  const run = () => fn(scheme);
  listeners.add(run);
  return () => {
    listeners.delete(run);
  };
}
