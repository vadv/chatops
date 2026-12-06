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
  const app = windows.find((client) => {
    try {
      return new URL(client.url).origin === target.origin;
    } catch {
      return false;
    }
  });
  if (app) {
    try {
      // The ordinary case: this worker controls the window and can take it there itself.
      await app.navigate(target.href);
    } catch {
      // A window this worker does not control — the usual shape of an installed app raised
      // before the worker claimed it. It routes itself instead: `openWindow` would only bring
      // an already-open window forward without changing its route, and the click would look
      // like it opened the wrong chat, or nothing at all.
      app.postMessage({ chat_navigate: target.pathname + target.search });
    }
    try {
      await app.focus();
    } catch {
      // Focusing is a nicety; the window has already been told where to go.
    }
    return;
  }
  try {
    return await self.clients.openWindow(target.href);
  } catch {
    // No window to reuse and the browser refused to open one. Nothing else to try.
  }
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
