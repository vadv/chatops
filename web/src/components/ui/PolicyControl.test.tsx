// The policy editor as the service's catalog feeds it: the categories the chat decides
// about, and the tools that are on for every chat whatever it decides.

import { fireEvent, render, screen } from '@testing-library/react';
import { beforeEach, expect, it, vi } from 'vitest';
import { store } from '../../lib/store';
import type { ToolCategory, ToolPolicy } from '../../lib/types';
import { PolicyControl, PolicyPanel, alwaysOn, enabledTools, toolAllows } from './PolicyControl';

const tool = (name: string, read_only: boolean, always = false) => ({ name, read_only, always, description: '' });
const catalog: ToolCategory[] = [
  { id: 'memory', tools: [tool('memory_list', true), tool('memory_write', false)] },
  { id: 'thread', tools: [tool('thread_read', true)] },
  { id: 'web', tools: [tool('web_search', true, true)] },
  { id: 'vision', tools: [tool('image_describe', true, true)] },
];

beforeEach(() => {
  store.state = { ...store.state, tools: catalog };
});

const plan: ToolPolicy = { mode: 'plan', categories: ['memory'] };

it('knows the categories the chat has no say in', () => {
  expect(catalog.filter(alwaysOn).map((c) => c.id)).toEqual(['web', 'vision']);
  expect(enabledTools(catalog, plan)).toBe(3);
  expect(toolAllows(plan, 'web', true, true)).toBe(true);
  expect(toolAllows(plan, 'web', true)).toBe(false);
  expect(toolAllows(plan, 'memory', false)).toBe(false);
});

it('lists them as always on, and leaves only the chat’s own categories to tick', () => {
  const onChange = vi.fn();
  render(<PolicyPanel policy={plan} onChange={onChange} />);
  expect(screen.getByText(/always on/)).toBeInTheDocument();
  // The safe tools are named in one condensed line, not as an editor of their own.
  expect(screen.getByText(/web_search · image_describe/)).toBeInTheDocument();
  expect(screen.getByText('3 of 5')).toBeInTheDocument();
  expect(screen.getAllByRole('checkbox').map((b) => b.querySelector('.policy-cat-name')?.textContent)).toEqual(['memory', 'thread']);
  fireEvent.click(screen.getByRole('checkbox', { name: /^thread/ }));
  expect(onChange).toHaveBeenCalledWith({ mode: 'plan', categories: ['memory', 'thread'] });
});

it('forgets an always-on category that an older chat still lists, at the first change', () => {
  const onChange = vi.fn();
  render(<PolicyPanel policy={{ mode: 'act', categories: ['memory', 'web'] }} onChange={onChange} />);
  fireEvent.click(screen.getByRole('checkbox', { name: /^thread/ }));
  expect(onChange).toHaveBeenCalledWith({ mode: 'act', categories: ['memory', 'thread'] });
});

it('opens the editor from the chip and flips the mode at a click', () => {
  const onChange = vi.fn();
  render(<PolicyControl policy={plan} onChange={onChange} />);
  fireEvent.click(screen.getByRole('button', { name: /Mode: plan/ }));
  fireEvent.click(screen.getByRole('tab', { name: 'Act' }));
  expect(onChange).toHaveBeenCalledWith(expect.objectContaining({ mode: 'act' }));
});

it('keeps the tool names one click deep, per category', () => {
  render(<PolicyPanel policy={plan} onChange={vi.fn()} />);
  // A wall of names is not the answer to "what may it do": the purposes are.
  expect(screen.queryByText('memory_list')).toBeNull();
  expect(screen.getByText('what this chat remembers')).toBeInTheDocument();
  fireEvent.click(screen.getByRole('button', { name: 'Tools of memory' }));
  expect(screen.getByText('memory_list')).toBeInTheDocument();
  expect(screen.getByText('memory_write')).toBeInTheDocument();
  fireEvent.click(screen.getByRole('button', { name: 'Tools of memory' }));
  expect(screen.queryByText('memory_list')).toBeNull();
});
