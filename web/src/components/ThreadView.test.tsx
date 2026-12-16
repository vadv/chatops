import { fireEvent, render, screen, within } from '@testing-library/react';
import { beforeEach, expect, it, vi } from 'vitest';
import { PREF_THINKING } from '../lib/keys';
import { prefs } from '../lib/prefs';
import { ThreadStore, useThread } from '../lib/thread';
import type { AssistantBlock, Block, ToolBlock } from '../lib/types';
import { ThreadView } from './ThreadView';

vi.mock('../lib/thread', async (original) => ({ ...(await original<typeof import('../lib/thread')>()), useThread: vi.fn() }));
vi.mock('./thread/Composer', () => ({ Composer: () => null }));
vi.mock('./hands/TerminalDock', () => ({ TerminalDock: () => null }));
vi.mock('./injections/Injections', () => ({ Injections: () => null }));

const ts = '2026-12-16T05:00:00Z';
const user: Block = { kind: 'user', seq: 1, ts, complete: true, text: 'Check' };
const step = (seq: number, text = '', call = true): AssistantBlock => ({
  kind: 'assistant',
  seq,
  ts,
  complete: true,
  parts: [
    { t: 'thinking', text: 'Thought ' + seq, ms: 120 },
    ...(text ? [{ t: 'text' as const, text }] : []),
    ...(call ? [{ t: 'tool' as const, name: 'memory_list', id: 'c' + seq, args: '{}', input: {} }] : []),
  ],
});
const tool = (seq: number): ToolBlock => ({
  kind: 'tool',
  seq,
  ts,
  complete: true,
  name: 'memory_list',
  call: 'c' + (seq - 1),
  output: 'ok',
  ok: true,
  ms: 12,
});
const history = [user, step(2, 'First'), tool(3), step(4), tool(5), step(6, 'Second'), tool(7)];
function show(blocks: Block[], status = 'running') {
  const store = new ThreadStore('t');
  const meta = { id: 't', chat: 'c', title: 'Test', updated: ts, status, last_seq: blocks.at(-1)?.seq, queue: [] };
  store.apply({ type: 'snapshot', blocks, meta, total: blocks.length, has_more: false });
  vi.mocked(useThread).mockReturnValue(store.getSnapshot());
  return <ThreadView id="t" />;
}
const opened = () => Array.from(document.querySelectorAll('.thinking.open .thinking-body'), (el) => el.textContent);
const messages = () => Array.from(document.querySelectorAll('.tl-row[data-kind="assistant"] .md'), (el) => el.textContent?.trim());

beforeEach(() => prefs.set(PREF_THINKING, 3));

it('evicts on new reasoning, not on tools, and never folds a message into Activity', () => {
  const { rerender } = render(show(history));
  expect(opened()).toEqual(['Thought 2', 'Thought 4', 'Thought 6']);
  const answer = step(8, 'Final', false);
  rerender(show([...history, answer]));
  expect(opened()).toEqual(['Thought 4', 'Thought 6', 'Thought 8']);
  expect(messages()).toEqual(['First', 'Second', 'Final']);
  rerender(show([...history, answer], 'idle'));
  expect(opened()).toEqual([]);
  expect(messages()).toEqual(['First', 'Second', 'Final']);
  fireEvent.click(screen.getByRole('button', { name: /Activity/ }));
  expect(messages()).toEqual(['First', 'Second', 'Final']);
});

it('keeps the reader’s window through completion until they return to the end', () => {
  const { container, rerender } = render(show(history));
  fireEvent.wheel(container.querySelector('.scroller')!, { deltaY: -30 });
  rerender(show([...history, step(8, 'Final', false)], 'idle'));
  expect(opened()).toEqual(['Thought 2', 'Thought 4', 'Thought 6']);
  fireEvent.click(container.querySelector('.jump')!);
  expect(opened()).toEqual([]);
});

it('keeps a manually opened technical step outside Activity until closed', () => {
  prefs.set(PREF_THINKING, 0);
  const { rerender } = render(show(history));
  expect(opened()).toEqual([]);
  const head = screen.getAllByRole('button', { name: /Thought/ })[1];
  fireEvent.click(head);
  rerender(show([...history, step(8, 'Final', false)], 'idle'));
  expect(opened()).toEqual(['Thought 4']);
  fireEvent.click(head);
  expect(screen.getByRole('button', { name: /Activity/ })).toBeInTheDocument();
});

it('changes the window in the thread menu without changing ordinary messages', () => {
  prefs.set(PREF_THINKING, false);
  render(show(history));
  expect(opened()).toEqual([]);
  for (const [label, count] of [
    ['1', 1],
    ['2', 2],
    ['All', 3],
    ['Off', 0],
  ] as const) {
    fireEvent.click(screen.getByRole('button', { name: 'Thread actions' }));
    const menu = within(screen.getByRole('group', { name: 'Live reasoning' }));
    fireEvent.click(menu.getByRole('button', { name: label }));
    expect(opened()).toHaveLength(count);
    expect(messages()).toEqual(['First', 'Second']);
    expect(JSON.parse(localStorage.getItem(PREF_THINKING)!)).toBe(label === 'All' ? 'all' : count);
  }
});
