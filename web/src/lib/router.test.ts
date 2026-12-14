import { afterEach, expect, it } from 'vitest';
import { isLocalPath, navigate, originThreadId, routeFromServiceWorker } from './router';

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

// The settings sheet closes back to the thread it was opened from: the origin rides in the
// pushed entry's state. A replace — the legacy redirect — and anything that is not a settings
// route remember nothing, so a direct visit falls back to home.
it('a settings sheet remembers where it was opened from, and only a push does', () => {
  history.replaceState(null, '', '/t/one');
  navigate('/c/c1/settings');
  expect((history.state as { from?: string } | null)?.from).toBe('/t/one');

  history.replaceState(null, '', '/t/two');
  navigate('/c/c1/settings', true);
  expect(history.state).toBeNull();

  history.replaceState(null, '', '/t/three');
  navigate('/t/four');
  expect(history.state).toBeNull();
});
it('a window without a service worker has nothing to listen to', () => {
  expect(() => routeFromServiceWorker(undefined)).not.toThrow();
});

// The sheet over a thread reads its origin out of the pushed entry's state: only a thread
// route names one, and only an in-app path can be an origin at all.
it('the origin an entry remembers names a thread, and only a local one', () => {
  expect(isLocalPath('/t/t1')).toBe(true);
  expect(isLocalPath('//evil.example')).toBe(false);
  expect(isLocalPath('https://evil.example')).toBe(false);
  expect(isLocalPath(undefined)).toBe(false);

  expect(originThreadId('/t/t1')).toBe('t1');
  expect(originThreadId('/t/t1?x=1')).toBe('t1');
  expect(originThreadId('/c/c1/settings')).toBeNull();
  expect(originThreadId('/')).toBeNull();
  expect(originThreadId('//evil.example')).toBeNull();
  expect(originThreadId('https://evil.example')).toBeNull();
  expect(originThreadId(undefined)).toBeNull();
  expect(originThreadId(null)).toBeNull();
});
