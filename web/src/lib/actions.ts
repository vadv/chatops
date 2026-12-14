// Things the user can do to chats and threads, shared by the sidebar, the thread
// header, the chat page and the command palette. Each one reports its own failures.

import { api, messageOf } from './api';
import { copyText } from './clipboard';
import { confirm } from './confirm';
import { navigate } from './router';
import { store } from './store';
import { toast } from './toasts';
import type { ChatMeta, ThreadMeta } from './types';

const report = (err: unknown) => toast(messageOf(err), 'error');

/** A fresh chat with one thread in it, opened right away. */
export async function startChat(prompt?: string, title = 'New chat'): Promise<ThreadMeta | null> {
  try {
    const chat = await api.createChat({ title, prompt: prompt ?? 'default' });
    // On screen at once, without waiting for the stream: a down SSE must not hide the chat.
    store.upsertChat(chat);
    const thread = await api.createThread(chat.id);
    store.upsertThread(thread);
    navigate(`/t/${thread.id}`);
    return thread;
  } catch (err) {
    report(err);
    return null;
  }
}

export async function startThread(chat: string): Promise<ThreadMeta | null> {
  try {
    const thread = await api.createThread(chat);
    store.upsertThread(thread);
    navigate(`/t/${thread.id}`);
    return thread;
  } catch (err) {
    report(err);
    return null;
  }
}

// Renames are inline where the name stands: ui/InlineRename, never a prompt().

export async function toggleThreadClosed(thread: ThreadMeta) {
  try {
    await api.patchThread(thread.id, { status: thread.status === 'closed' ? 'idle' : 'closed' });
  } catch (err) {
    report(err);
  }
}

export async function deleteThread(thread: ThreadMeta) {
  const name = thread.title || 'untitled';
  if (!(await confirm(`Delete the thread “${name}”? It is moved to trash/.`, 'Delete'))) return;
  try {
    await api.deleteThread(thread.id);
    if (location.pathname === `/t/${thread.id}`) navigate('/');
  } catch (err) {
    report(err);
  }
}

export async function deleteChat(chat: ChatMeta) {
  if (!(await confirm(`Delete the chat “${chat.title || 'untitled'}” with all its threads and memory? It is moved to trash/.`, 'Delete')))
    return;
  try {
    await api.deleteChat(chat.id);
    if (location.pathname.startsWith(`/c/${chat.id}`)) navigate('/');
  } catch (err) {
    report(err);
  }
}

/** Plan ↔ act. A chat's mode is the one thing that lets its model change anything. */
export async function toggleChatMode(chat: ChatMeta) {
  const mode = chat.mode === 'act' ? 'plan' : 'act';
  try {
    await api.patchChat(chat.id, { mode });
    toast(mode === 'act' ? 'Act mode: the tools of this chat are on' : 'Plan mode: read-only', 'ok');
  } catch (err) {
    report(err);
  }
}

export async function stopThread(id: string) {
  try {
    await api.stop(id);
  } catch (err) {
    report(err);
  }
}

export async function retryThread(id: string) {
  try {
    await api.retry(id);
  } catch (err) {
    report(err);
  }
}

/** Point a thread at another server. A thread keeps exactly one, so an empty choice is
 *  refused; a refusal is reported and rethrown so the composer can put its chip back. */
export async function pointThreadAt(id: string, name: string | null): Promise<void> {
  if (!name) return;
  try {
    await api.patchThread(id, { provider: name });
  } catch (err) {
    report(err);
    throw err;
  }
}

/** The export needs the key header, so it is fetched and saved rather than linked. */
export async function exportThread(id: string, title: string) {
  try {
    const text = await api.exportThread(id);
    const name = `${title || id}.md`.replace(/[^\p{L}\p{N} ._()-]+/gu, '_');
    const url = URL.createObjectURL(new Blob([text], { type: 'text/markdown' }));
    const link = Object.assign(document.createElement('a'), { href: url, download: name });
    link.click();
    setTimeout(() => URL.revokeObjectURL(url), 1000);
  } catch (err) {
    report(err);
  }
}

export async function copyLink(id: string) {
  const url = `${location.origin}/t/${id}`;
  try {
    await copyText(url);
    toast('Link copied', 'ok');
  } catch {
    toast(url, 'info');
  }
}
