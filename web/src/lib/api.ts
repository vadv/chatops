// Thin fetch wrapper: every call carries the access key; a 401 raises a global event
// so the UI can ask for one.

import type {
  Block,
  Bootstrap,
  BrowserPushSubscription,
  ChatDetail,
  ChatMeta,
  ContextReport,
  Delivery,
  DryRun,
  FoldReport,
  Job,
  JobInput,
  NotificationEventSettings,
  Prompt,
  PromptMeta,
  ProviderConfig,
  ProviderRow,
  PushConfig,
  ScheduleInfo,
  StorageReport,
  ThreadMeta,
  ThreadPage,
  ToolPolicy,
  WorkspaceEntry,
} from './types';
import type { Container, EngineStatus, SearchResults, SecretKind, SecretMeta, SecretsStatus, ShellInfo } from './types';

const KEY = 'chat.key';

export class ApiError extends Error {
  status: number;
  code: string;

  constructor(status: number, code: string, message: string) {
    super(message);
    this.status = status;
    this.code = code;
  }
}

export const key = {
  get: (): string | null => {
    try {
      return localStorage.getItem(KEY);
    } catch {
      return null;
    }
  },
  set: (value: string | null) => {
    try {
      if (value) localStorage.setItem(KEY, value);
      else localStorage.removeItem(KEY);
    } catch {
      /* storage unavailable: the key lasts for the session only */
    }
  },
};

export function messageOf(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

async function call<T>(method: string, path: string, body?: unknown, plain = false): Promise<T> {
  const headers: Record<string, string> = { Accept: 'application/json' };
  const k = key.get();
  if (k) headers.Authorization = `Bearer ${k}`;
  if (body !== undefined) headers['Content-Type'] = plain ? 'text/plain' : 'application/json';

  const res = await fetch(`/api${path}`, {
    method,
    headers,
    body: body === undefined ? undefined : plain ? String(body) : JSON.stringify(body),
  });
  if (res.status === 401) window.dispatchEvent(new Event('chat:unauthorized'));

  const text = await res.text();
  if (!res.ok) {
    let message = `${res.status} ${res.statusText}`;
    try {
      const parsed = JSON.parse(text);
      if (parsed?.error?.message) message = parsed.error.message;
    } catch {
      /* not json: keep the status line */
    }
    throw new ApiError(res.status, 'http', message);
  }
  return (text ? JSON.parse(text) : undefined) as T;
}

export const api = {
  bootstrap: () => call<Bootstrap>('GET', '/bootstrap'),
  pushConfig: () => call<PushConfig>('GET', '/notifications'),
  storage: () => call<StorageReport>('GET', '/storage'),
  emptyTrash: () => call<{ removed: number }>('DELETE', '/storage/trash'),
  deleteChatAttachments: (id: string) => call<{ removed: number }>('DELETE', `/chats/${id}/attachments`),

  savePushEvents: (events: NotificationEventSettings) => call<void>('PUT', '/notifications', events),
  subscribePush: (subscription: BrowserPushSubscription) => call<void>('PUT', '/notifications/subscription', subscription),
  unsubscribePush: (endpoint: string) => call<void>('DELETE', '/notifications/subscription', { endpoint }),
  /** The saved providers. A key never comes back: a row carries `key_hint` in its place. */
  providers: () => call<ProviderConfig>('GET', '/providers'),
  /**
   * Replace the whole list — a row missing from it is a row that was removed. A row whose
   * `key` is absent keeps the stored one, so an edit that does not name a key cannot lose it.
   */
  saveProviders: (config: { default: string | null; providers: ProviderRow[] }) => call<ProviderConfig>('PUT', '/providers', config),
  /** Ask one server which models it runs, with the key that belongs to it. */
  testProvider: (row: ProviderRow) => call<{ models: string[]; error: string | null }>('POST', '/providers/test', row),

  keys: () => call<{ keys: { key: string; source: string }[] }>('GET', '/keys'),
  addKey: (value?: string) => call<{ key: string }>('POST', '/keys', value ? { key: value } : {}),
  removeKey: (value: string) => call<void>('DELETE', `/keys/${encodeURIComponent(value)}`),

  prompts: () => call<{ prompts: PromptMeta[] }>('GET', '/prompts'),
  prompt: (id: string) => call<Prompt>('GET', `/prompts/${id}`),
  createPrompt: (p: { id: string; title?: string; description?: string; body?: string }) => call<Prompt>('POST', '/prompts', p),
  updatePrompt: (id: string, patch: { title?: string; description?: string; body?: string }) =>
    call<Prompt>('PUT', `/prompts/${id}`, patch),
  deletePrompt: (id: string) => call<void>('DELETE', `/prompts/${id}`),

  createChat: (body: { title?: string; prompt?: string } & Partial<ToolPolicy>) => call<ChatMeta>('POST', '/chats', body),
  chat: (id: string) => call<ChatDetail>('GET', `/chats/${id}`),
  patchChat: (id: string, patch: { title?: string; prompt?: string; description?: string } & Partial<ToolPolicy>) =>
    call<ChatMeta>('PATCH', `/chats/${id}`, patch),
  deleteChat: (id: string) => call<void>('DELETE', `/chats/${id}`),

  readMemory: (chat: string, path: string) =>
    call<{ path: string; content: string }>('GET', `/chats/${chat}/memory?path=${encodeURIComponent(path)}`),
  writeMemory: (chat: string, path: string, content: string) =>
    call<{ path: string; size: number }>('PUT', `/chats/${chat}/memory?path=${encodeURIComponent(path)}`, content, true),
  deleteMemory: (chat: string, path: string) => call<void>('DELETE', `/chats/${chat}/memory?path=${encodeURIComponent(path)}`),

  containers: (chat: string) => call<{ containers: Container[]; engine: EngineStatus }>('GET', `/chats/${chat}/containers`),
  containerAction: (chat: string, name: string, action: 'stop' | 'start' | 'remove') =>
    call<void>('POST', `/chats/${chat}/containers/${encodeURIComponent(name)}/${action}`),
  containerLogs: (chat: string, name: string, tail = 200) =>
    call<{ name: string; logs: string }>('GET', `/chats/${chat}/containers/${encodeURIComponent(name)}/logs?tail=${tail}`),

  workspace: (chat: string) => call<{ entries: WorkspaceEntry[]; exists: boolean }>('GET', `/chats/${chat}/workspace`),
  /** Ranked search over the chat's workspace; one `q` per formulation. */
  search: (chat: string, ask: { q: string[]; path?: string; kind?: string; since?: string; sort?: string; limit?: number }) => {
    const params = new URLSearchParams();
    for (const q of ask.q) params.append('q', q);
    for (const field of ['path', 'kind', 'since', 'sort'] as const) if (ask[field]) params.set(field, ask[field] as string);
    if (ask.limit) params.set('limit', String(ask.limit));
    return call<SearchResults>('GET', `/chats/${chat}/search?${params}`);
  },
  readWorkspaceFile: (chat: string, path: string) =>
    call<{ path: string; binary: boolean; content?: string }>('GET', `/chats/${chat}/workspace/file?path=${encodeURIComponent(path)}`),
  writeWorkspaceFile: (chat: string, path: string, content: string) =>
    call<{ path: string; size: number }>('PUT', `/chats/${chat}/workspace/file?path=${encodeURIComponent(path)}`, content, true),
  deleteWorkspaceFile: (chat: string, path: string) =>
    call<void>('DELETE', `/chats/${chat}/workspace/file?path=${encodeURIComponent(path)}`),
  /** An attachment the operator puts into the chat: raw bytes under `attachments/`. */
  uploadWorkspaceFile: async (chat: string, file: File): Promise<{ path: string; size: number }> => {
    const res = await fetch(`/api/chats/${chat}/workspace/upload?name=${encodeURIComponent(file.name)}`, {
      method: 'POST',
      headers: { Authorization: `Bearer ${key.get() ?? ''}`, 'Content-Type': 'application/octet-stream' },
      body: file,
    });
    if (!res.ok)
      throw new ApiError(res.status, 'http', (await res.json().catch(() => ({})))?.error?.message ?? `upload failed: ${res.status}`);
    return res.json();
  },
  /** A file's bytes, to download or to look at something that is not text. */
  workspaceFileRaw: async (chat: string, path: string): Promise<Blob> => {
    const res = await fetch(`/api/chats/${chat}/workspace/file/raw?path=${encodeURIComponent(path)}`, {
      headers: { Authorization: `Bearer ${key.get() ?? ''}` },
    });
    if (!res.ok) throw new ApiError(res.status, 'http', `download failed: ${res.status}`);
    return res.blob();
  },

  /** The chat's own secrets, and beside them the service's shared ones. */
  secrets: (chat: string) =>
    call<{ secrets: SecretMeta[]; shared?: SecretMeta[] | null; key: SecretsStatus }>('GET', `/chats/${chat}/secrets`),
  createSecret: (chat: string, body: { name: string; description?: string; value: string }) =>
    call<SecretMeta>('POST', `/chats/${chat}/secrets`, body),
  updateSecret: (chat: string, name: string, body: { description?: string; value?: string }) =>
    call<SecretMeta>('PATCH', `/chats/${chat}/secrets/${encodeURIComponent(name)}`, body),
  revealSecret: (chat: string, name: string) =>
    call<{ name: string; description: string; value: string | null; value_base64: string | null }>(
      'GET',
      `/chats/${chat}/secrets/${encodeURIComponent(name)}`,
    ),
  deleteSecret: (chat: string, name: string) => call<void>('DELETE', `/chats/${chat}/secrets/${encodeURIComponent(name)}`),
  generateSecret: (chat: string, body: { name: string; kind: SecretKind; description?: string }) =>
    call<{ secret: SecretMeta; kind: SecretKind; public: string | null }>('POST', `/chats/${chat}/secrets/generate`, body),
  // The service's own secrets, shared by every chat: the keys of the providers it calls.
  sharedSecrets: () => call<{ secrets: SecretMeta[]; key: SecretsStatus }>('GET', '/secrets'),
  createSharedSecret: (body: { name: string; description?: string; value: string }) => call<SecretMeta>('POST', '/secrets', body),
  updateSharedSecret: (name: string, body: { description?: string; value?: string }) =>
    call<SecretMeta>('PATCH', `/secrets/${encodeURIComponent(name)}`, body),
  revealSharedSecret: (name: string) =>
    call<{ name: string; description: string; value: string | null; value_base64: string | null }>(
      'GET',
      `/secrets/${encodeURIComponent(name)}`,
    ),
  deleteSharedSecret: (name: string) => call<void>('DELETE', `/secrets/${encodeURIComponent(name)}`),
  generateSharedSecret: (body: { name: string; kind: SecretKind; description?: string }) =>
    call<{ secret: SecretMeta; kind: SecretKind; public: string | null }>('POST', '/secrets/generate', body),

  createThread: (chat: string, title?: string) => call<ThreadMeta>('POST', `/chats/${chat}/threads`, { title }),
  thread: (id: string, limit = 60) => call<ThreadPage>('GET', `/threads/${id}?limit=${limit}`),
  blocksBefore: (id: string, before: number, limit = 100) =>
    call<{ blocks: Block[]; has_more: boolean }>('GET', `/threads/${id}/blocks?before=${before}&limit=${limit}`),
  /** `attachments`: files already under the chat's attachments/, by path. */
  postMessage: (id: string, text: string, attachments: string[] = [], when: Delivery = 'queue') =>
    call<{ queued: boolean; id: string }>(
      'POST',
      `/threads/${id}/messages`,
      attachments.length ? { text, attachments, when } : { text, when },
    ),
  answerQuestion: (id: string, question: string, choice: string) =>
    call<{ answered: boolean; choice: string }>('POST', `/threads/${id}/answer`, { question, choice }),
  digest: (id: string) => call<{ upto: number; text: string }>('GET', `/threads/${id}/digest`),
  context: (id: string) => call<ContextReport>('GET', `/threads/${id}/context`),
  /** Move the oldest turns into the digest now. Only while the thread is idle. */
  fold: (id: string) => call<FoldReport>('POST', `/threads/${id}/compact`),
  /** Shells the service keeps in the chat's containers. */
  shells: (chat: string) => call<{ shells: ShellInfo[] }>('GET', `/chats/${chat}/shells`),
  openShell: (chat: string, name: string) => call<ShellInfo>('POST', `/chats/${chat}/containers/${encodeURIComponent(name)}/shells`),
  closeShell: (chat: string, id: string) => call<void>('DELETE', `/chats/${chat}/shells/${id}`),
  stop: (id: string) => call<void>('POST', `/threads/${id}/stop`),
  retry: (id: string) => call<{ queued: boolean; id: string }>('POST', `/threads/${id}/retry`),
  cancelQueued: (id: string, queuedId: string) => call<void>('DELETE', `/threads/${id}/queue/${queuedId}`),
  patchThread: (id: string, patch: { title?: string; status?: string; provider?: string }) =>
    call<ThreadMeta>('PATCH', `/threads/${id}`, patch),
  deleteThread: (id: string) => call<void>('DELETE', `/threads/${id}`),

  jobs: () => call<{ jobs: Job[] }>('GET', '/jobs'),
  job: (id: string) => call<Job>('GET', `/jobs/${id}`),
  createJob: (body: JobInput) => call<Job>('POST', '/jobs', body),
  updateJob: (id: string, body: JobInput & { enabled?: boolean }) => call<Job>('PATCH', `/jobs/${id}`, body),
  deleteJob: (id: string) => call<void>('DELETE', `/jobs/${id}`),
  runJob: (id: string) => call<Job | { error: { message: string } }>('POST', `/jobs/${id}/run`),
  dryRunJob: (body: { thread: string; prompt: string }) => call<DryRun>('POST', '/jobs/dry-run', body),
  describe: (schedule: string) => call<ScheduleInfo>('GET', `/jobs/describe?schedule=${encodeURIComponent(schedule)}`),

  /** The export needs the key header, so it is fetched rather than linked. */
  exportThread: async (id: string): Promise<string> => {
    const res = await fetch(`/api/threads/${id}/export`, {
      headers: { Authorization: `Bearer ${key.get() ?? ''}` },
    });
    if (!res.ok) throw new ApiError(res.status, 'http', `export failed: ${res.status}`);
    return res.text();
  },
};
