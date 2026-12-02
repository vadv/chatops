// A localStorage-backed preference store. Values can be read and written from
// anywhere (menus, the command palette) and every `usePref` consumer updates.

import { useCallback, useSyncExternalStore } from 'react';

class Prefs {
  private values = new Map<string, unknown>();
  private listeners = new Map<string, Set<() => void>>();

  get<T>(name: string, initial: T): T {
    if (!this.values.has(name)) {
      let value = initial;
      try {
        const raw = localStorage.getItem(name);
        if (raw !== null) value = JSON.parse(raw) as T;
      } catch {
        /* unreadable: fall back to the default */
      }
      this.values.set(name, value);
    }
    return this.values.get(name) as T;
  }

  set<T>(name: string, value: T) {
    this.values.set(name, value);
    try {
      localStorage.setItem(name, JSON.stringify(value));
    } catch {
      /* private mode: the preference lasts for the tab */
    }
    for (const l of this.listeners.get(name) ?? []) l();
  }

  subscribe(name: string, fn: () => void) {
    const set = this.listeners.get(name) ?? new Set();
    set.add(fn);
    this.listeners.set(name, set);
    return () => {
      set.delete(fn);
    };
  }
}

export const prefs = new Prefs();

export function usePref<T>(name: string, initial: T): [T, (value: T) => void] {
  const value = useSyncExternalStore(
    (fn) => prefs.subscribe(name, fn),
    () => prefs.get(name, initial),
    () => prefs.get(name, initial),
  );
  const set = useCallback((next: T) => prefs.set(name, next), [name]);
  return [value, set];
}
