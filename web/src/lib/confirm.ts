// A yes/no question for the user, answered in a dialog. The state lives here so that
// plain functions (see lib/actions) can ask; components/ui/Dialog renders it.

import { useSyncExternalStore } from 'react';

export interface Ask {
  message: string;
  verb: string;
  resolve: (ok: boolean) => void;
}

let current: Ask | null = null;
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

/** `await confirm('Delete it?', 'Delete')` resolves true when the user goes ahead. */
export function confirm(message: string, verb = 'Confirm'): Promise<boolean> {
  return new Promise((resolve) => {
    current = { message, verb, resolve };
    emit();
  });
}

export function settle(ok: boolean) {
  const ask = current;
  current = null;
  emit();
  ask?.resolve(ok);
}

export function useAsk(): Ask | null {
  return useSyncExternalStore(
    subscribe,
    () => current,
    () => current,
  );
}
