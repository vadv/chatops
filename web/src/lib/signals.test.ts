import { beforeEach, expect, it } from 'vitest';
import { isUnread, loadSeen, providerHealth, saveSeen, threadSignal } from './signals';
import type { ThreadMeta } from './types';

const thread = (patch: Partial<ThreadMeta> = {}): ThreadMeta => ({
  id: 't1',
  chat: 'c1',
  title: 'Deploy',
  status: 'idle',
  created: '',
  updated: '',
  digest_upto: 0,
  last_error: null,
  queue: [],
  blocks: 0,
  last_seq: 40,
  provider: 'home',
  ...patch,
});
const question = { id: 'q1', question: 'Which environment?', choices: [], expires: '2099-01-01T00:00:00.000Z' };

beforeEach(() => localStorage.clear());

it('what came after the last look is unread; an unseen thread with nothing in it is not', () => {
  expect(isUnread(thread(), {})).toBe(true);
  expect(isUnread(thread(), { t1: 40 })).toBe(false);
  expect(isUnread(thread({ last_seq: 0 }), {})).toBe(false);
});

it('a thread says its most urgent state first', () => {
  expect(threadSignal(thread({ waiting_for_user: question, status: 'running', last_error: 'x' }), {})).toBe('waiting');
  expect(threadSignal(thread({ status: 'running', last_error: 'x' }), {})).toBe('running');
  expect(threadSignal(thread({ last_error: 'x' }), {})).toBe('error');
  expect(threadSignal(thread({}), {})).toBe('unread');
  expect(threadSignal(thread(), { t1: 40 })).toBe('idle');
  expect(threadSignal(thread({ status: 'closed', last_error: 'x' }), {})).toBe('idle');
});

it('what was seen survives a reload; an unreadable store reads as empty', () => {
  saveSeen({ t1: 7 });
  expect(loadSeen()).toEqual({ t1: 7 });
  localStorage.setItem('chat.seen', '{broken');
  expect(loadSeen()).toEqual({});
});

it('the model says nothing until a turn has asked it something', () => {
  expect(providerHealth([thread()], 'home')).toBeNull();
  expect(providerHealth([thread({ last_error: '401 Unauthorized' })], undefined)).toBeNull();
});

it('a refusal is named by its code, and a plain failure does not blame the model', () => {
  expect(providerHealth([thread({ last_error: 'model server answered 401 Unauthorized' })], 'home')).toMatchObject({
    kind: 'refused',
    code: '401',
  });
  expect(providerHealth([thread({ last_error: 'context is too long' })], 'home')).toMatchObject({ kind: 'failed' });
});

it('a refusal outranks a failure from before it, and another model is not this one', () => {
  const older = thread({ last_error: 'context is too long', updated: new Date(Date.now() - 3_600_000).toISOString() });
  const newer = thread({ last_error: '403 Forbidden', updated: new Date(Date.now() - 60_000).toISOString() });
  expect(providerHealth([older, newer], 'home')).toMatchObject({ kind: 'refused', code: '403' });
  expect(providerHealth([thread({ last_error: '401 Unauthorized', provider: 'deepseek' })], 'home')).toBeNull();
  // A thread that never named a model was on the service's own, so it counts.
  expect(providerHealth([thread({ last_error: '401 Unauthorized', provider: '' })], 'home')).toMatchObject({ kind: 'refused' });
});

it('a reading a day old is a memory, and a running turn has not failed yet', () => {
  const stale = thread({ last_error: '401 Unauthorized', updated: new Date(Date.now() - 90_000_000).toISOString() });
  expect(providerHealth([stale], 'home')).toBeNull();
  expect(providerHealth([thread({ status: 'running', last_error: '401 Unauthorized' })], 'home')).toBeNull();
});
