import { expect, it } from 'vitest';
import type { ToolCategory } from './types';
import { scriptSuggestions } from './scriptSuggestions';

const catalog: ToolCategory[] = [
  {
    id: 'memory',
    tools: [
      { name: 'memory_read', read_only: true, description: 'Read a note.' },
      { name: 'memory_write', read_only: false, description: 'Write a note.' },
    ],
  },
];

it('offers every tool by the name a script calls, with what it does', () => {
  const all = scriptSuggestions(catalog);
  expect(all.slice(0, 2).map((s) => s.label)).toEqual(['tools.memory_read', 'tools.memory_write']);
  expect(all[0]).toMatchObject({ label: 'tools.memory_read', detail: 'memory', info: 'Read a note.' });
  expect(all.map((s) => s.label)).toEqual(expect.arrayContaining(['inject', 'state', 'http.request', 'http.json', 'json.decode']));
  expect(all.find((s) => s.label === 'state')?.kind).toBe('variable');
});
