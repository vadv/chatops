// What the script editor offers as a path is typed.

import { expect, it } from 'vitest';
import { suggest, type Suggestion } from './CodeEditor';

const all: Suggestion[] = [
  { label: 'tools.memory_read', detail: 'memory' },
  { label: 'tools.memory_write', detail: 'memory' },
  { label: 'inject', detail: 'function' },
  { label: 'state', kind: 'variable' },
  { label: 'return', kind: 'keyword' },
];

it('offers by the path typed, and not the word just finished', () => {
  expect(suggest(all, 'tools.me').map((s) => s.label)).toEqual(['tools.memory_read', 'tools.memory_write']);
  expect(suggest(all, 'in')).toEqual([{ label: 'inject', detail: 'function', info: undefined, type: 'function' }]);
  expect(suggest(all, 'inject')).toEqual([]);
  expect(suggest(all, 'TOOLS.MEMORY_W')).toHaveLength(1);
});

it('names kinds as the list shows them', () => {
  expect(suggest(all, 'st')[0].type).toBe('variable');
  expect(suggest(all, 'ret')[0].type).toBe('keyword');
  // A path with a dot in it is a property; a whole label typed out offers nothing.
  expect(suggest(all, 'tools.memory_read')).toEqual([]);
  expect(suggest(all, 'tools.memory_w')[0].type).toBe('property');
});
