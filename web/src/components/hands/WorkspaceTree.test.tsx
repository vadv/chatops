// The workspace listing becomes a tree: no duplicates, a parent before its
// children, folders before files, siblings by name — whatever the walk's order.

import { expect, it } from 'vitest';
import type { WorkspaceEntry } from '../../lib/types';
import { orderTree } from './WorkspaceTree';

const file = (path: string): WorkspaceEntry => ({ path, dir: false, link: false, size: 1 });
const dir = (path: string): WorkspaceEntry => ({ path, dir: true, link: false, size: 0 });

it('orders the listing as a tree and drops the duplicate folders', () => {
  const entries = [
    file('build/build.sh'),
    file('Dockerfile'),
    dir('build'),
    file('build/builder.Dockerfile'),
    dir('build'), // the walk said it twice
    file('.bashrc'),
    dir('release'),
    file('release/out.tgz'),
    dir('__pycache__'),
    file('notes.md'),
  ];
  expect(orderTree(entries).map((e) => e.path)).toEqual([
    '__pycache__',
    'build',
    'build/build.sh',
    'build/builder.Dockerfile',
    'release',
    'release/out.tgz',
    '.bashrc',
    'Dockerfile',
    'notes.md',
  ]);
});

it('keeps a parent right before its children even at depth', () => {
  const entries = [file('a/b/c/deep.txt'), file('a/top.txt'), dir('a'), dir('a/b'), dir('a/b/c')];
  expect(orderTree(entries).map((e) => e.path)).toEqual(['a', 'a/b', 'a/b/c', 'a/b/c/deep.txt', 'a/top.txt']);
});
