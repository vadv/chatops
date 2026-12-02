// Transient messages at the bottom of the screen, optionally with one action.

import { useSyncExternalStore } from 'react';

export type ToastKind = 'info' | 'ok' | 'error';
export interface ToastAction {
  label: string;
  run: () => void;
}

export interface Toast {
  id: number;
  message: string;
  kind: ToastKind;
  action?: ToastAction;
}

class Toasts {
  list: Toast[] = [];
  private listeners = new Set<() => void>();
  private next = 1;

  subscribe = (fn: () => void) => {
    this.listeners.add(fn);
    return () => {
      this.listeners.delete(fn);
    };
  };

  getSnapshot = (): Toast[] => this.list;

  push(message: string, kind: ToastKind = 'info', action?: ToastAction) {
    const entry = { id: this.next++, message, kind, action };
    this.list = [...this.list.slice(-3), entry];
    this.emit();
    const ttl = kind === 'error' ? 9000 : action ? 8000 : 4000;
    setTimeout(() => this.dismiss(entry.id), ttl);
  }

  dismiss(id: number) {
    this.list = this.list.filter((t) => t.id !== id);
    this.emit();
  }

  private emit() {
    for (const l of this.listeners) l();
  }
}

export const toasts = new Toasts();

export function toast(message: string, kind: ToastKind = 'info', action?: ToastAction) {
  toasts.push(message, kind, action);
}

export function useToasts(): Toast[] {
  return useSyncExternalStore(toasts.subscribe, toasts.getSnapshot, toasts.getSnapshot);
}
