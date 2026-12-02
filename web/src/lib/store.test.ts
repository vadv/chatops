import { beforeEach, expect, it } from 'vitest';
import { store } from './store';

// The service's events as the page's store takes them.
beforeEach(() => {
  store.state = { ...store.state, chats: [], threads: {}, secretsVersion: {}, sharedSecretsVersion: 0 };
});

it("a changed secret of one chat is that chat's news", () => {
  store.apply({ type: 'secrets', data: { chat: 'c1' } } as never);
  expect(store.state.secretsVersion.c1).toBe(1);
  expect(store.state.secretsVersion.c2).toBeUndefined();
});

it("a changed shared secret is every chat's news", () => {
  store.state = { ...store.state, chats: [{ id: 'c1' } as never, { id: 'c2' } as never] };
  store.apply({ type: 'secrets', data: { chat: null, shared: true } } as never);
  expect(store.state.secretsVersion).toEqual({ c1: 1, c2: 1 });
  expect(store.state.sharedSecretsVersion).toBe(1);
});
