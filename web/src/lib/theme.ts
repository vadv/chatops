// The look follows the system until the user says otherwise. The scheme in force sits on
// `<html data-theme>`, so the stylesheet has one place to switch: every token is defined
// once for dark and once for light.

import { useSyncExternalStore } from 'react';

export type ThemeChoice = 'system' | 'light' | 'dark';
export type Scheme = 'light' | 'dark';

const KEY = 'chat.theme';
const ORDER: ReadonlyArray<readonly [ThemeChoice, string]> = [
  ['system', 'System'],
  ['light', 'Light'],
  ['dark', 'Dark'],
];

function read(): ThemeChoice {
  const saved = localStorage.getItem(KEY);
  return saved === 'light' || saved === 'dark' ? saved : 'system';
}

let choice: ThemeChoice = read();
let scheme: Scheme = 'dark';
const listeners = new Set<() => void>();
const emit = () => {
  for (const l of listeners) l();
};

const systemDark = () => window.matchMedia('(prefers-color-scheme: dark)');

/** Put the scheme in force on the page, and tell everyone which one it is. */
function apply() {
  scheme = choice === 'system' ? (systemDark().matches ? 'dark' : 'light') : choice;
  document.documentElement.dataset.theme = scheme;
  const meta = document.querySelector<HTMLMetaElement>('meta[name="theme-color"]');
  if (meta) meta.content = getComputedStyle(document.documentElement).getPropertyValue('--bg-0').trim();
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

export function setThemeChoice(next: ThemeChoice) {
  choice = next;
  if (next === 'system') localStorage.removeItem(KEY);
  else localStorage.setItem(KEY, next);
  apply();
}

export const THEME_OPTIONS = ORDER;

export function useThemeChoice(): ThemeChoice {
  return useSyncExternalStore(
    (fn) => {
      listeners.add(fn);
      return () => {
        listeners.delete(fn);
      };
    },
    () => choice,
    () => choice,
  );
}

/** Re-run when the scheme in force changes — a canvas, a terminal, an icon. */
export function onSchemeChange(fn: (scheme: Scheme) => void): () => void {
  const run = () => fn(scheme);
  listeners.add(run);
  return () => {
    listeners.delete(run);
  };
}
