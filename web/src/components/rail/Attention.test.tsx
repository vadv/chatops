import { render } from '@testing-library/react';
import { expect, it } from 'vitest';
import type { State } from '../../lib/store';
import type { ChatMeta, ThreadMeta } from '../../lib/types';
import { Attention } from './Attention';

const thread = (id: string, patch: Partial<ThreadMeta> = {}): ThreadMeta => ({
  id,
  chat: 'c1',
  title: id,
  status: 'idle',
  created: '',
  updated: new Date(Date.now() - 2 * 60_000).toISOString(),
  digest_upto: 0,
  last_error: null,
  queue: [],
  blocks: 0,
  last_seq: 40,
  ...patch,
});

const chat = (id: string, title: string): ChatMeta => ({ id, title }) as ChatMeta;

const state = (threads: ThreadMeta[]): State =>
  ({ chats: [chat('c1', 'Main'), chat('c2', 'Ops')], threads: Object.fromEntries(threads.map((t) => [t.id, t])) }) as State;

const headings = (el: HTMLElement) => [...el.querySelectorAll('.side-heading')].map((h) => h.textContent?.replace(/\s+/g, ' ').trim());
const rows = (el: HTMLElement) => [...el.querySelectorAll('.rail-row')].map((r) => r.className.replace('rail-row ', ''));

it('says nothing while every thread is quiet', () => {
  const { container } = render(<Attention state={state([thread('t1'), thread('t2')])} />);
  expect(container.innerHTML).toBe('');
});

it('counts what waits and what runs, each in its own section', () => {
  const { container } = render(
    <Attention
      state={state([
        thread('q', { waiting_for_user: { id: 'p', question: 'Delete pgdata?', choices: [], expires: '' } }),
        thread('bad', { last_error: 'model server answered 401 Unauthorized' }),
        thread('run', { status: 'running', phase: 'tools' }),
        thread('closed-quiet', { status: 'closed', last_error: 'stale' }),
      ])}
    />,
  );
  expect(headings(container)).toEqual(['Needs you 2', 'Running 1']);
  expect(rows(container)).toEqual(['is-waiting', 'is-failed', 'is-running']);
});

it('puts the question and the chat under the row, and the code and the age beside it', () => {
  const { container } = render(
    <Attention
      state={state([
        thread('q', { chat: 'c2', waiting_for_user: { id: 'p', question: 'Delete pgdata?', choices: [], expires: '' } }),
        thread('bad', { last_error: 'model server answered 401 Unauthorized' }),
      ])}
    />,
  );
  expect(container.querySelector('.rail-ask')?.textContent).toBe('Delete pgdata?');
  expect(container.querySelector('.rail-chat')?.textContent).toBe('Ops');
  expect([...container.querySelectorAll('.is-failed .rail-state span')].map((s) => s.textContent)).toEqual(['401', '2m']);
});

it('names the phase of a running turn and offers a stop', () => {
  const { container } = render(<Attention state={state([thread('run', { status: 'running', phase: 'tools' })])} />);
  expect(container.querySelector('.rail-phase')?.textContent).toBe('running tools');
  expect(container.querySelector('.rail-timer')?.textContent).toMatch(/^\d\d:\d\d\.\d$/);
  expect(container.querySelector('.rail-stop')).not.toBeNull();
});

it('leaves a closed thread with an old error out of it', () => {
  const { container } = render(<Attention state={state([thread('t', { status: 'closed', last_error: '401' })])} />);
  expect(container.innerHTML).toBe('');
});

it('leaves a failure older than a day out of it, as providerHealth does', () => {
  const { container } = render(
    <Attention
      state={state([
        thread('old', { last_error: 'model server answered 401', updated: new Date(Date.now() - 2 * 86_400_000).toISOString() }),
      ])}
    />,
  );
  expect(container.innerHTML).toBe('');
});
