// The form as it schedules a script: a code box, a test run that shows what the script
// would do, and the kind on the way to the service.

import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { InjectionForm } from './InjectionForm';

// The editor window is CodeMirror under a lazy import; a box that reports what is
// typed, with the window's save, stands in for it here.
vi.mock('../ui/EditorWindow', () => ({
  EditorWindow: (props: { value: string; onChange: (next: string) => void; onSave: () => void }) => (
    <div role="dialog" aria-label="Editor">
      <textarea aria-label="Script" value={props.value} onChange={(e) => props.onChange(e.target.value)} />
      <button onClick={props.onSave}>Use script</button>
    </div>
  ),
}));

const posts = () => (fetch as unknown as { mock: { calls: [RequestInfo | URL, RequestInit | undefined][] } }).mock.calls;

beforeEach(() => {
  localStorage.setItem('chat.key', 'k');
  vi.stubGlobal(
    'fetch',
    vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      if (init?.method === 'POST' && url.endsWith('/jobs/dry-run')) {
        return new Response(
          JSON.stringify({
            ok: true,
            error: null,
            output: 'dry run: not injected',
            calls: '→ inject: dry run: not injected\n',
            injected: 0,
          }),
          { status: 200 },
        );
      }
      if (init?.method === 'POST' && url.endsWith('/jobs')) {
        return new Response(JSON.stringify({ id: 'j1' }), { status: 201 });
      }
      throw new Error(`unexpected ${init?.method ?? 'GET'} ${url}`);
    }),
  );
});
afterEach(() => vi.unstubAllGlobals());

it('schedules a message without a kind field it does not need', async () => {
  render(<InjectionForm thread="t1" onDone={vi.fn()} />);
  fireEvent.change(screen.getByPlaceholderText(/Check certificate expiry/), { target: { value: 'Check the edge' } });
  fireEvent.click(screen.getByRole('button', { name: 'Schedule' }));
  await waitFor(() => expect(posts().some(([u]) => String(u).endsWith('/jobs'))).toBe(true));
  const body = JSON.parse(String(posts().find(([u]) => String(u).endsWith('/jobs'))?.[1]?.body));
  expect(body).toMatchObject({ thread: 't1', kind: 'message', prompt: 'Check the edge' });
});

it('schedules an isolated new thread for every injection', async () => {
  render(<InjectionForm thread="t1" onDone={vi.fn()} />);
  fireEvent.change(screen.getByPlaceholderText(/Check certificate expiry/), { target: { value: 'Check the edge' } });
  fireEvent.click(screen.getByRole('tab', { name: 'New thread per injection' }));
  fireEvent.click(screen.getByRole('button', { name: 'Schedule' }));
  await waitFor(() => expect(posts().some(([u]) => String(u).endsWith('/jobs'))).toBe(true));
  const body = JSON.parse(String(posts().find(([u]) => String(u).endsWith('/jobs'))?.[1]?.body));
  expect(body).toMatchObject({ thread: 't1', target: 'new_thread', prompt: 'Check the edge' });
});

it('takes a script, tries it without scheduling, then schedules it as one', async () => {
  render(<InjectionForm thread="t1" onDone={vi.fn()} />);
  fireEvent.click(screen.getByRole('tab', { name: 'Script' }));
  // The script is written in its own window, and becomes the form's when saved there.
  fireEvent.click(screen.getByRole('button', { name: 'Write in editor' }));
  const code = await screen.findByLabelText('Script');
  fireEvent.change(code, { target: { value: '-- Watch\ninject{ text = "hi" }' } });
  fireEvent.click(screen.getByRole('button', { name: 'Use script' }));
  await waitFor(() => expect(screen.queryByRole('dialog', { name: 'Editor' })).not.toBeInTheDocument());
  expect(screen.getByText(/-- Watch/)).toBeInTheDocument();
  expect(screen.getByRole('button', { name: 'Open editor' })).toBeInTheDocument();
  // A test run: shown, and nothing scheduled.
  fireEvent.click(screen.getByRole('button', { name: 'Test run' }));
  await screen.findByText(/Test run — it ran to the end/);
  // Once in the output, once in the trace of its calls.
  expect(screen.getAllByText(/dry run: not injected/)).toHaveLength(2);
  expect(posts().some(([u]) => String(u).endsWith('/jobs'))).toBe(false);
  fireEvent.click(screen.getByRole('button', { name: 'Schedule' }));
  await waitFor(() => expect(posts().some(([u]) => String(u).endsWith('/jobs'))).toBe(true));
  const body = JSON.parse(String(posts().find(([u]) => String(u).endsWith('/jobs'))?.[1]?.body));
  expect(body).toMatchObject({ kind: 'script', prompt: '-- Watch\ninject{ text = "hi" }', if_busy: 'queue' });
});
