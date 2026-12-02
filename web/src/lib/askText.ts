// A one-field question — a new file's path, a prompt's id — answered in the app's own
// dialog, never the browser's prompt(). The state lives here so plain functions can
// ask; components/ui/Dialog renders it, next to the yes/no ConfirmHost.

import { useSyncExternalStore } from 'react';

export interface TextAsk {
  title: string;
  /** What the field is for, shown above it. */
  label: string;
  initial: string;
  verb: string;
  /** An answer that breaks the rule is not accepted; the message says why. */
  validate?: (value: string) => string | null;
  resolve: (value: string | null) => void;
}

let current: TextAsk | null = null;
const listeners = new Set<() => void>();

const emit = () => {
  for (const l of listeners) l();
};

const subscribe = (fn: () => void) => {
  listeners.add(fn);
  return () => {
    listeners.delete(fn);
  };
};

/** `await askText({...})` resolves the trimmed answer, or null when cancelled. */
export function askText(ask: Omit<TextAsk, 'resolve'>): Promise<string | null> {
  return new Promise((resolve) => {
    current = { ...ask, resolve };
    emit();
  });
}

export function settleText(value: string | null) {
  const ask = current;
  current = null;
  emit();
  ask?.resolve(value);
}

export function useTextAsk(): TextAsk | null {
  return useSyncExternalStore(
    subscribe,
    () => current,
    () => current,
  );
}
