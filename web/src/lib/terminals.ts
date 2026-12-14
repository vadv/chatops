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
export function openDock(chat: string, name?: string, type?: string) {
  return reveal(chat, { name, type });
}

/** A tab in the rail identifies a session, not just its container. */
export function openSession(chat: string, id: string) {
  return reveal(chat, { id });
}

/** Match the numbering under each container in the rail, even with interleaved tabs. */
export function terminalTitle(shells: ShellInfo[], shell: ShellInfo): string {
  const siblings = shells.filter((s) => s.name === shell.name);
  return siblings.length < 2 ? shell.name : `${shell.name} · ${siblings.findIndex((s) => s.id === shell.id) + 1}`;
}

let selection = 0;
function show(chat: string, logs: string | null) {
  const request = ++selection;
  const reset = state.chat !== chat || logs !== null;
  set({
    ...(state.chat !== chat && { shells: [], active: null }),
    chat,
    open: true,
    collapsed: false,
    full: reset ? false : state.full,
    logs,
  });
  return request;
}

async function reveal(chat: string, target: { name?: string; type?: string; id?: string; fresh?: boolean }) {
  const request = show(chat, null);
  try {
    const { shells } = await api.shells(chat);
    if (selection !== request) return;
    set({ shells });
    const { name, type, id } = target;
    let next = id ? shells.find((s) => s.id === id) : shells.find((s) => s.name === name && !s.exited);
    if (name && (target.fresh || !next)) {
      const created = await api.openShell(chat, name);
      if (state.chat !== chat) return;
      next = created;
      set({ shells: [...state.shells.filter((s) => s.id !== created.id), created] });
      if (selection !== request) return;
    }
    if (id && !next) toast('This terminal is no longer available.', 'error');
    next ??= shells.find((s) => s.id === state.active) ?? shells.find((s) => !s.exited) ?? shells[0];
    set({ active: next?.id ?? null });
    if (type && next) {
      waiting.set(next.id, type);
      terminalEvents.dispatchEvent(new CustomEvent('type', { detail: next.id }));
    }
  } catch (err) {
    if (selection === request) toast(messageOf(err), 'error');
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
  selection++;
  set({ active: id, logs: null });
}

/** Put a container's logs in front of the shells: what a container row in the rail asks for. */
export function showLogs(chat: string, name: string) {
  show(chat, name);
}

/** Back to the shells from the logs. */
export function hideLogs() {
  set({ logs: null });
}

/** The list as the service has it now. */
export async function refreshShells(chat: string) {
  try {
    // A GET started as the dock opened must not erase a later creation or close.
    const before = state.shells;
    const { shells } = await api.shells(chat);
    if (state.chat === chat && state.shells === before) set({ shells });
  } catch (err) {
    toast(messageOf(err), 'error');
  }
}

/** A new shell in a container, in front. */
export function newShell(chat: string, name: string) {
  return reveal(chat, { name, fresh: true });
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
