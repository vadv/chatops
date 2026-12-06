import { afterEach, expect, it } from 'vitest';
import { routeFromServiceWorker } from './router';

afterEach(() => {
  history.replaceState(null, '', '/');
});

it('a service worker asking for a route takes the window there', () => {
  const channel = new EventTarget();
  const stop = routeFromServiceWorker(channel as unknown as ServiceWorkerContainer);
  channel.dispatchEvent(new MessageEvent('message', { data: { chat_navigate: '/t/one' } }));
  expect(location.pathname).toBe('/t/one');

  // Anything that is not an in-app path is not a route to follow.
  channel.dispatchEvent(new MessageEvent('message', { data: { chat_navigate: 'https://evil.example' } }));
  expect(location.pathname).toBe('/t/one');

  stop();
  channel.dispatchEvent(new MessageEvent('message', { data: { chat_navigate: '/t/two' } }));
  expect(location.pathname).toBe('/t/one');
});

it('a window without a service worker has nothing to listen to', () => {
  expect(() => routeFromServiceWorker(undefined)).not.toThrow();
});
