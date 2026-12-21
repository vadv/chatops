// The Injections page: editing an injection opens it, not a new one, and a run is one
// click away on the card.

import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { beforeEach, expect, it, vi } from 'vitest';
import { store } from '../../lib/store';
import type { Job, ThreadMeta } from '../../lib/types';
import { JobsPage } from './JobsPage';

vi.mock('../ui/EditorWindow', () => ({
  EditorWindow: (props: { value: string; onChange: (next: string) => void; onSave: () => void }) => (
    <div role="dialog" aria-label="Editor">
      <textarea aria-label="Script" value={props.value} onChange={(e) => props.onChange(e.target.value)} />
      <button onClick={props.onSave}>Use script</button>
    </div>
  ),
}));

const job: Job = {
  id: 'j1',
  thread: 't1',
  target: 'thread',
  chat: 'c1',
  name: 'Watch the edge',
  schedule: '*/5 * * * *',
  schedule_text: 'Every 5 minutes',
  enabled: true,
  if_busy: 'queue',
  created: '2026-12-01T10:00:00Z',
  updated: '2026-12-01T11:00:00Z',
  next_run: '2999-01-01T00:00:00Z',
  last_run: null,
  last_status: null,
  runs: 0,
  prompt: '-- Watch the edge\nreturn "ok"',
  thread_title: 'Ops',
  chat_title: 'OPS',
  kind: 'script',
  last_output: null,
  failures: 0,
  state: null,
};

beforeEach(() => {
  store.state = {
    ...store.state,
    jobs: { j1: job },
    threads: { t1: { id: 't1', chat: 'c1', title: 'Ops', status: 'idle', created: job.created, updated: job.updated } as ThreadMeta },
    chats: [{ id: 'c1', title: 'OPS', mode: 'act', categories: [] } as never],
  };
});

it('has Run on the card itself', () => {
  render(<JobsPage />);
  expect(screen.getByRole('button', { name: 'Run' })).toBeInTheDocument();
  expect(screen.getByText('script')).toBeInTheDocument();
});

it('Edit opens the injection as it is, in the editor', async () => {
  render(<JobsPage />);
  fireEvent.click(screen.getByRole('button', { name: 'Injection actions' }));
  fireEvent.click(screen.getByRole('button', { name: 'Edit' }));
  expect(screen.getByRole('heading', { level: 2, name: 'Edit injection' })).toBeInTheDocument();
  expect(screen.getByText(/-- Watch the edge/)).toBeInTheDocument();
  fireEvent.click(screen.getByRole('button', { name: 'Open editor' }));
  const code = await screen.findByLabelText('Script');
  expect(code).toHaveValue('-- Watch the edge\nreturn "ok"');
  fireEvent.click(screen.getByRole('button', { name: 'Use script' }));
  expect((screen.getByPlaceholderText('Watch the things') as HTMLInputElement).value).toBe('Watch the edge');
  // Saved as the same injection.
  fireEvent.click(screen.getByRole('button', { name: 'Save' }));
  await waitFor(() => expect(store.state.jobs.j1.name).toBe('Watch the edge'));
});
