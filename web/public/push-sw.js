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
  event.waitUntil(
    self.registration.showNotification(data.title || 'chat', {
      body: data.body || '',
      tag: data.tag,
      icon: '/icons/icon-192.png',
      data: { url: data.url || '/' },
    }),
  );
});

self.addEventListener('notificationclick', (event) => {
  event.notification.close();
  const target = new URL(event.notification.data?.url || '/', self.location.origin);
  event.waitUntil(
    self.clients.matchAll({ type: 'window', includeUncontrolled: true }).then(async (windows) => {
      const app = windows.find((client) => new URL(client.url).origin === target.origin);
      if (app) {
        await app.navigate(target.href);
        return app.focus();
      }
      return self.clients.openWindow(target.href);
    }),
  );
});
