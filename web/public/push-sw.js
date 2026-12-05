// Push only. There is deliberately no fetch handler and no Cache API usage: application
// assets always come from the service, so deploying a binary can never leave a stale SPA.
self.addEventListener('install', () => self.skipWaiting());
self.addEventListener('activate', (event) => event.waitUntil(self.clients.claim()));

self.addEventListener('push', (event) => {
  let data = {};
  try {
    data = event.data ? event.data.json() : {};
  } catch {
    data = { title: 'chat', body: 'A thread changed' };
  }
  // Safari currently has no Notification.actions. There the body click opens the same pending
  // question in the app; supporting browsers get at most their own advertised number of buttons.
  const supportsActions = 'actions' in self.Notification.prototype;
  const requested = supportsActions && Array.isArray(data.actions) ? data.actions : [];
  const maxActions = self.Notification.maxActions ?? requested.length;
  const options = {
    body: data.body || '',
    tag: data.tag,
    icon: '/icons/icon-192.png',
    actions: requested.slice(0, maxActions),
    silent: data.resolved === true,
    renotify: false,
    data: {
      url: data.url || '/',
      thread: data.thread,
      question: data.question,
      token: data.token,
    },
  };
  event.waitUntil(
    (async () => {
      try {
        await self.registration.showNotification(data.title || 'chat', options);
      } catch {
        // An action-bearing notification can be rejected even when feature detection was wrong.
        // A visible plain fallback keeps the userVisibleOnly promise.
        await self.registration.showNotification(data.title || 'chat', { ...options, actions: [] });
      }
    })(),
  );
});

async function openThread(url) {
  const target = new URL(url || '/', self.location.origin);
  const windows = await self.clients.matchAll({ type: 'window', includeUncontrolled: true });
  const app = windows.find((client) => new URL(client.url).origin === target.origin);
  if (app) {
    try {
      await app.navigate(target.href);
      return await app.focus();
    } catch {
      // `includeUncontrolled` can return a client that cannot be navigated by this worker.
    }
  }
  return self.clients.openWindow(target.href);
}

async function answerFromPush(notification, action) {
  const { thread, question, token, url } = notification.data || {};
  try {
    const response = await fetch(`/api/threads/${encodeURIComponent(thread)}/answer-from-push`, {
      method: 'POST',
      credentials: 'same-origin',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ question, choice: action, token }),
    });
    if (response.status === 409 || response.status === 410) {
      // Another device answered first, or the question expired. This is already resolved, not
      // a reason to yank the operator into a chat they just acted on.
      notification.close();
      return;
    }
    if (!response.ok) throw new Error(`answer failed: ${response.status}`);
    // The backend broadcasts the answer and sends the same-tag replacement to every browser.
    // Do not open a chat the operator explicitly answered without leaving the notification.
    notification.close();
  } catch {
    // Offline or an mTLS failure: the thread is the safe fallback.
    notification.close();
    await openThread(url);
  }
}

self.addEventListener('notificationclick', (event) => {
  const { thread, question, token } = event.notification.data || {};
  if (event.action && thread && question && token) {
    event.waitUntil(answerFromPush(event.notification, event.action));
    return;
  }
  event.notification.close();
  event.waitUntil(openThread(event.notification.data?.url));
});
