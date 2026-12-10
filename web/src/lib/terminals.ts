// The terminal dock of a thread: which of the chat's shells are open, which one is in
// front, how tall the dock is and whether it covers the page. The shells themselves live
// in the service (see src/shells.rs): hiding the dock closes nothing.

import { useEffect, useSyncExternalStore } from 'react';
import { api, messageOf } from './api';
import { toast } from './toasts';
import type { ShellInfo } from './types';

export interface DockState {
  chat: string | null;
  /** The panel with the terminals is on screen. */
  open: boolean;
  /** Only the strip is: collapsed, one click from back. */
  collapsed: boolean;
  /** Covering the page under the header. */
  full: boolean;
  /** Height in pixels when docked. */
  height: number;
  active: string | null;
  shells: ShellInfo[];
  /** The container whose logs are in front, instead of a shell. Null: a shell is. */
  logs: string | null;
}

const HEIGHT = 'chat.termHeight';

let state: DockState = {
  chat: null,
  open: false,
  collapsed: false,
  full: false,
  height: clampHeight(Number(localStorage.getItem(HEIGHT)) || 320),
  active: null,
  shells: [],
  logs: null,
};
const listeners = new Set<() => void>();
const emit = () => {
  for (const l of listeners) l();
};
const set = (patch: Partial<DockState>) => {
  state = { ...state, ...patch };
  emit();
};
const subscribe = (fn: () => void) => {
  listeners.add(fn);
  return () => {
    listeners.delete(fn);
  };
};

export function useDock(): DockState {
  return useSyncExternalStore(
    subscribe,
    () => state,
    () => state,
  );
}

function clampHeight(px: number): number {
  // No more than 45% of the window: the thread above stays readable and writable.
  return Math.min(Math.max(px, 140), Math.max(140, Math.round(window.innerHeight * 0.45)));
}

/** Text waiting to be typed into a shell once the page is attached to it. */
const waiting = new Map<string, string>();
/** Tells a shell's view that text is waiting for it — it may be attached already. */
export const terminalEvents = new EventTarget();

/** Show the dock of a chat. With a container, a shell of its own is in front: the one
 *  already open there, or a new one. `type` goes into that shell, for the user to run. */
export async function openDock(chat: string, name?: string, type?: string) {
  if (state.chat !== chat) set({ chat, shells: [], active: null, collapsed: false });
  set({ open: true, collapsed: false });
  let shells: ShellInfo[];
  try {
    shells = (await api.shells(chat)).shells;
  } catch (err) {
    toast(messageOf(err), 'error');
    return;
  }
  if (state.chat !== chat) return;
  set({ shells });
  if (!name) {
    if (!shells.some((s) => s.id === state.active)) set({ active: (shells.find((s) => !s.exited) ?? shells[0])?.id ?? null });
    return;
  }
  const live = shells.find((s) => s.name === name && !s.exited);
  if (live) {
    set({ active: live.id });
    if (type) {
      waiting.set(live.id, type);
      terminalEvents.dispatchEvent(new CustomEvent('type', { detail: live.id }));
    }
    return;
  }
  const shell = await api.openShell(chat, name).catch((err: unknown) => {
    toast(messageOf(err), 'error');
    return null;
  });
  if (!shell || state.chat !== chat) return;
  set({ shells: [...state.shells.filter((s) => s.id !== shell.id), shell], active: shell.id });
  if (type) {
    waiting.set(shell.id, type);
    terminalEvents.dispatchEvent(new CustomEvent('type', { detail: shell.id }));
  }
}

/** Collapse the dock to a strip; the shells go on, and the strip brings them back. */
export function collapseDock() {
  set({ open: false, collapsed: true, full: false });
}

export function expandDock() {
  set({ open: true, collapsed: false });
}

export function toggleDock(chat: string) {
  if (state.chat !== chat) return void openDock(chat);
  if (state.open) collapseDock();
  else expandDock();
}

export function toggleFull() {
  set({ full: !state.full });
}

export function dockHeight(px: number) {
  state = { ...state, height: clampHeight(px) };
  localStorage.setItem(HEIGHT, String(state.height));
  emit();
}

export function activate(id: string) {
  set({ active: id, logs: null });
}

/** Put a container's logs in front of the shells: what a container row in the rail asks for. */
export function showLogs(chat: string, name: string) {
  if (state.chat !== chat) state = { ...state, chat };
  set({ open: true, collapsed: false, full: false, logs: name });
}

/** Back to the shells from the logs. */
export function hideLogs() {
  set({ logs: null });
}

/** The list as the service has it now. */
export async function refreshShells(chat: string) {
  try {
    const shells = (await api.shells(chat)).shells;
    if (state.chat === chat) set({ shells });
  } catch (err) {
    toast(messageOf(err), 'error');
  }
}

/** A new shell in a container, in front. */
export async function newShell(chat: string, name: string) {
  try {
    const shell = await api.openShell(chat, name);
    if (state.chat !== chat) return;
    set({ shells: [...state.shells, shell], active: shell.id });
  } catch (err) {
    toast(messageOf(err), 'error');
  }
}

/** End a shell in its container and take it off the dock. */
export async function closeShell(chat: string, id: string) {
  const rest = state.shells.filter((s) => s.id !== id);
  set({ shells: rest, active: state.active === id ? (rest[rest.length - 1]?.id ?? null) : state.active });
  waiting.delete(id);
  try {
    await api.closeShell(chat, id);
  } catch (err) {
    toast(messageOf(err), 'error');
  }
}

/** The service said this shell's output ended. */
export function shellExited(id: string) {
  set({ shells: state.shells.map((s) => (s.id === id ? { ...s, exited: true } : s)) });
}

/** Take what is waiting to be typed into a shell. */
export function takeWaiting(id: string): string | undefined {
  const text = waiting.get(id);
  waiting.delete(id);
  return text;
}

/** A shell the dock no longer shows a page for — it stays open in the service. */
export function forgetShell(id: string) {
  const rest = state.shells.filter((s) => s.id !== id);
  set({ shells: rest, active: state.active === id ? (rest[rest.length - 1]?.id ?? null) : state.active });
}

/** Ctrl/⌘ ` shows and hides the dock of the thread's chat. It lives here, apart from the
 *  dock's own module, so that a thread page does not load the terminal to know the key. */
export function useDockShortcut(chat: string | undefined) {
  useEffect(() => {
    if (!chat) return;
    const onKey = (e: KeyboardEvent) => {
      if ((e.ctrlKey || e.metaKey) && e.key === '`') {
        e.preventDefault();
        toggleDock(chat);
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [chat]);
}
