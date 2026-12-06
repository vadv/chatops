import { afterEach, describe, expect, it, vi } from 'vitest';
import source from '../../public/push-sw.js?raw';

type NotificationData = { url: string; thread: string; question: string; token: string };
type WorkerEvent = {
  data?: { json: () => Record<string, unknown> };
  action?: string;
  notification?: {
    data: NotificationData;
    close: ReturnType<typeof vi.fn>;
  };
  waitUntil: (promise: Promise<unknown>) => void;
};
type Handler = (event: WorkerEvent) => void;

function worker(actionsSupported = true) {
  const handlers: Record<string, Handler> = {};
  const notificationApi = {
    prototype: actionsSupported ? { actions: [] } : {},
    maxActions: 2,
  };
  const sw = {
    Notification: notificationApi,
    location: { origin: 'https://chat.example' },
    registration: { showNotification: vi.fn().mockImplementation(() => Promise.resolve()) },
    clients: {
      claim: vi.fn().mockImplementation(() => Promise.resolve()),
      matchAll: vi.fn().mockResolvedValue([]),
      openWindow: vi.fn().mockImplementation(() => Promise.resolve()),
    },
    skipWaiting: vi.fn(),
    addEventListener: (name: string, handler: Handler) => {
      handlers[name] = handler;
    },
  };
  vi.stubGlobal('self', sw);
  new Function(source)();
  return { handlers, sw };
}

afterEach(() => {
  vi.unstubAllGlobals();
  vi.clearAllMocks();
});

describe('the push-only service worker', () => {
  it('never intercepts application requests or uses the Cache API', () => {
    expect(source).not.toContain("addEventListener('fetch'");
    expect(source).not.toContain('caches.');
  });

  it('shows no more actions than the browser advertises', async () => {
    const { handlers, sw } = worker();
    const event = {
      data: {
        json: () => ({
          title: 'VPN',
          question: 'q1',
          token: 'secret',
          actions: [
            { action: 'one', title: 'One' },
            { action: 'two', title: 'Two' },
            { action: 'three', title: 'Three' },
          ],
        }),
      },
      waitUntil: vi.fn(),
    };
    handlers.push(event);
    await event.waitUntil.mock.calls[0][0];
    expect(sw.registration.showNotification).toHaveBeenCalledWith(
      'VPN',
      expect.objectContaining({
        actions: [
          { action: 'one', title: 'One' },
          { action: 'two', title: 'Two' },
        ],
      }),
    );
  });

  it('falls back to a plain notification where actions are unsupported', async () => {
    const { handlers, sw } = worker(false);
    const event = {
      data: { json: () => ({ title: 'VPN', actions: [{ action: 'approve', title: 'Approve' }] }) },
      waitUntil: vi.fn(),
    };
    handlers.push(event);
    await event.waitUntil.mock.calls[0][0];
    expect(sw.registration.showNotification.mock.calls[0][1].actions).toEqual([]);
  });

  it('answers with the question token without opening the chat', async () => {
    const { handlers, sw } = worker();
    const fetcher = vi.fn().mockResolvedValue({ ok: true });
    vi.stubGlobal('fetch', fetcher);
    const event = {
      action: 'approve',
      notification: {
        data: { url: '/t/t1', thread: 't1', question: 'q1', token: 'secret' },
        close: vi.fn(),
      },
      waitUntil: vi.fn(),
    };
    handlers.notificationclick(event);
    await event.waitUntil.mock.calls[0][0];
    const [url, request] = fetcher.mock.calls[0];
    expect(url).toBe('/api/threads/t1/answer-from-push');
    expect(JSON.parse(request.body)).toEqual({ question: 'q1', choice: 'approve', token: 'secret' });
    expect(event.notification.close).toHaveBeenCalledOnce();
    expect(sw.clients.openWindow).not.toHaveBeenCalled();
  });

  it('opens the thread when the action fails', async () => {
    const { handlers, sw } = worker();
    vi.stubGlobal('fetch', vi.fn().mockResolvedValue({ ok: false }));
    const event = {
      action: 'approve',
      notification: {
        data: { url: '/t/t1', thread: 't1', question: 'q1', token: 'secret' },
        close: vi.fn(),
      },
      waitUntil: vi.fn(),
    };
    handlers.notificationclick(event);
    await event.waitUntil.mock.calls[0][0];
    expect(sw.clients.openWindow).toHaveBeenCalledWith('https://chat.example/t/t1');
  });

  it('a losing device closes without opening, while a body click opens the thread', async () => {
    const { handlers, sw } = worker();
    vi.stubGlobal('fetch', vi.fn().mockResolvedValue({ ok: false, status: 409 }));
    const answered = {
      action: 'approve',
      notification: {
        data: { url: '/t/t1', thread: 't1', question: 'q1', token: 'secret' },
        close: vi.fn(),
      },
      waitUntil: vi.fn(),
    };
    handlers.notificationclick(answered);
    await answered.waitUntil.mock.calls[0][0];
    expect(answered.notification.close).toHaveBeenCalledOnce();
    expect(sw.clients.openWindow).not.toHaveBeenCalled();

    const body = {
      action: '',
      notification: {
        data: { url: '/t/t1', thread: 't1', question: 'q1', token: 'secret' },
        close: vi.fn(),
      },
      waitUntil: vi.fn(),
    };
    handlers.notificationclick(body);
    await body.waitUntil.mock.calls[0][0];
    expect(sw.clients.openWindow).toHaveBeenCalledWith('https://chat.example/t/t1');
  });

  it('a resolved replacement is silent and does not renotify', async () => {
    const { handlers, sw } = worker();
    const event = {
      data: { json: () => ({ title: 'VPN', resolved: true }) },
      waitUntil: vi.fn(),
    };
    handlers.push(event);
    await event.waitUntil.mock.calls[0][0];
    expect(sw.registration.showNotification.mock.calls[0][1]).toMatchObject({
      silent: true,
      renotify: false,
      actions: [],
    });
  });
  it('a window that is already open is told to route itself, not left where it was', async () => {
    const { handlers, sw } = worker();
    const app = {
      url: 'https://chat.example/t/old',
      postMessage: vi.fn(),
      focus: vi.fn().mockResolvedValue(undefined),
      navigate: vi.fn().mockRejectedValue(new Error('not controlled')),
    };
    sw.clients.matchAll.mockResolvedValue([app]);
    const event = {
      action: '',
      notification: {
        data: { url: '/t/new', thread: 't1', question: 'q1', token: 'secret' },
        close: vi.fn(),
      },
      waitUntil: vi.fn(),
    };
    handlers.notificationclick(event);
    await event.waitUntil.mock.calls[0][0];
    // Not `openWindow` (in an installed app it raises the old window without changing its
    // route), and the window is told to route itself because this worker may not control it.
    expect(app.postMessage).toHaveBeenCalledWith({ chat_navigate: '/t/new' });
    expect(app.focus).toHaveBeenCalledOnce();
    expect(sw.clients.openWindow).not.toHaveBeenCalled();
  });

  it('a controlled window is navigated directly, without a second route through the page', async () => {
    const { handlers, sw } = worker();
    const app = {
      url: 'https://chat.example/t/old',
      postMessage: vi.fn(),
      focus: vi.fn().mockResolvedValue(undefined),
      navigate: vi.fn().mockResolvedValue(undefined),
    };
    sw.clients.matchAll.mockResolvedValue([app]);
    const event = {
      action: '',
      notification: {
        data: { url: '/t/new', thread: 't1', question: 'q1', token: 'secret' },
        close: vi.fn(),
      },
      waitUntil: vi.fn(),
    };
    handlers.notificationclick(event);
    await event.waitUntil.mock.calls[0][0];
    expect(app.navigate).toHaveBeenCalledWith('https://chat.example/t/new');
    expect(app.postMessage).not.toHaveBeenCalled();
    expect(sw.clients.openWindow).not.toHaveBeenCalled();
  });

  it('with no window open, the browser is asked to open the thread and a refusal is survived', async () => {
    const { handlers, sw } = worker();
    sw.clients.matchAll.mockResolvedValue([]);
    sw.clients.openWindow.mockResolvedValueOnce({});
    let event = {
      action: '',
      notification: {
        data: { url: '/t/new', thread: 't1', question: 'q1', token: 'secret' },
        close: vi.fn(),
      },
      waitUntil: vi.fn(),
    };
    handlers.notificationclick(event);
    await event.waitUntil.mock.calls[0][0];
    expect(sw.clients.openWindow).toHaveBeenCalledWith('https://chat.example/t/new');

    sw.clients.openWindow.mockRejectedValueOnce(new Error('popups refused'));
    event = { ...event, waitUntil: vi.fn() };
    expect(() => handlers.notificationclick(event)).not.toThrow();
    await expect(event.waitUntil.mock.calls[0][0]).resolves.toBeUndefined();
  });
});
