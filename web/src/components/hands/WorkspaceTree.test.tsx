// The tree as rendered: the parent before its children, the depth as a visible
// indentation, the files of a folder never looking like its parent.

import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import type { WorkspaceEntry } from '../../lib/types';
import { WorkspaceTree } from './WorkspaceTree';

const file = (path: string): WorkspaceEntry => ({ path, dir: false, link: false, size: 10 });
const dir = (path: string): WorkspaceEntry => ({ path, dir: true, link: false, size: 0 });

beforeEach(() => {
  localStorage.setItem('chat.key', 'k');
  vi.stubGlobal(
    'fetch',
    vi.fn(async () =>
      Response.json({
        exists: true,
        entries: [
          // The walk's raw order, on purpose.
          file('gcloud.md'),
          file('memory/gshow.log'),
          dir('memory'),
          file('Dockerfile'),
          file('memory/gcloud-login.log'),
          file('.dockerignore'),
        ],
      }),
    ),
  );
});

afterEach(() => vi.unstubAllGlobals());

it('renders the listing as an indented tree, the parent before its children', async () => {
  render(<WorkspaceTree chat="c1" version="0" onOpen={() => {}} />);
  const items = await screen.findAllByRole('treeitem');
  const rows = items.map((li) => ({
    name: li.querySelector('.file-path')?.textContent,
    pad: (li as HTMLElement).style.paddingLeft,
  }));
  expect(rows).toEqual([
    { name: 'memory', pad: '12px' },
    { name: 'gcloud-login.log', pad: '26px' },
    { name: 'gshow.log', pad: '26px' },
    // The ROOT Dockerfile: not a child of memory, and it must not look like one.
    { name: '.dockerignore', pad: '12px' },
    { name: 'Dockerfile', pad: '12px' },
    { name: 'gcloud.md', pad: '12px' },
  ]);
});

it('a folded folder hides its children, a click on the name opens the file', async () => {
  const onOpen = vi.fn();
  render(<WorkspaceTree chat="c1" version="0" onOpen={onOpen} />);
  const items = await screen.findAllByRole('treeitem');
  fireEvent.click(items[0].querySelector('button')!); // fold memory
  await waitFor(() => expect(screen.getAllByRole('treeitem').length).toBe(4));
  expect(screen.queryByText('gshow.log')).toBeNull();
  fireEvent.click(items[0].querySelector('button')!); // unfold again
  await waitFor(() => expect(screen.getAllByRole('treeitem').length).toBe(6));
  fireEvent.click(screen.getByText('gshow.log'));
  expect(onOpen).toHaveBeenCalledWith('memory/gshow.log');
});
