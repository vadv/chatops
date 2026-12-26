// The composer as the operator uses it for files: attached into the chat's
// attachments/, shown as chips, sent with the message by path.

import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { Toasts } from '../Toasts';
import { pointThreadAt } from '../../lib/actions';
import { store, type State } from '../../lib/store';
import { Composer, UnsentDraft } from './Composer';

// A service with a server on it and one preselected: the composer refuses to send a thread that
// has nowhere to ask, so a test that sends needs one.
const withService = {
  ...store.state,
  providers: { default: 'deepseek', providers: [{ name: 'deepseek', model: 'deepseek-chat', key_hint: 'ab12' }] },
} as State;

// A second server to point at: the picker offers both, and the service default wears its mark.
const twoServers = {
  ...store.state,
  providers: {
    default: 'deepseek',
    providers: [
      { name: 'deepseek', model: 'deepseek-chat', key_hint: 'ab12' },
      { name: 'local', model: 'llama3', key_hint: null },
    ],
  },
} as State;

// What a server change costs, and how the service answers: the refusal test changes the reply,
// the race test holds it on the way.
const patches: Record<string, unknown>[] = [];
let patchReply = { status: 200, body: {} };
let holdPatch = false;
let releasePatch: ((r: Response) => void) | null = null;

let holdUpload = false;
let releaseUpload: ((r: Response) => void) | null = null;
let holdPost = false;
let releasePost: ((r: Response) => void) | null = null;
type Call = [RequestInfo | URL, RequestInit | undefined];
const calls = () => (fetch as unknown as { mock: { calls: Call[] } }).mock.calls;
const postsTo = (suffix: string) => calls().filter(([u, i]) => i?.method === 'POST' && String(u).endsWith(suffix));

beforeEach(() => {
  localStorage.setItem('chat.key', 'k');
  store.state = withService;
  patches.length = 0;
  patchReply = { status: 200, body: {} };
  holdPatch = false;
  releasePatch = null;

  holdUpload = false;
  releaseUpload = null;
  holdPost = false;
  releasePost = null;
  vi.stubGlobal(
    'fetch',
    vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      const upload = url.match(/\/workspace\/upload\?name=(.+)$/);
      if (init?.method === 'POST' && upload) {
        const reply = JSON.stringify({ path: `attachments/${upload[1]}`, size: 123 });
        if (holdUpload) {
          return new Promise<Response>((resolve) => {
            releaseUpload = resolve;
          });
        }
        return new Response(reply, { status: 200 });
      }
      if (init?.method === 'POST' && url.endsWith('/messages')) {
        if (holdPost) {
          return new Promise<Response>((resolve) => {
            releasePost = resolve;
          });
        }
        return new Response(JSON.stringify({ queued: false, id: 'm1' }), { status: 202 });
      }
      if (init?.method === 'PATCH' && url.endsWith('/threads/t1')) {
        patches.push(JSON.parse(String(init.body ?? '{}')));
        if (holdPatch) {
          return new Promise<Response>((resolve) => {
            releasePatch = resolve;
          });
        }
        return new Response(JSON.stringify(patchReply.body), { status: patchReply.status });
      }
      throw new Error(`unexpected ${init?.method ?? 'GET'} ${url}`);
    }),
  );
});

afterEach(() => vi.unstubAllGlobals());

const file = (name: string, type = 'image/png') => new File([new Uint8Array([1, 2, 3])], name, { type });

describe('Composer with attachments', () => {
  it('sends the text alone when nothing is attached', async () => {
    const { container } = render(<Composer thread="t1" chat="c1" running={false} disabled={false} provider="deepseek" />);
    fireEvent.change(container.querySelector('textarea')!, { target: { value: 'hello' } });
    fireEvent.click(screen.getByRole('button', { name: 'Send' }));
    await waitFor(() => expect(postsTo('/messages')).toHaveLength(1));
    expect(JSON.parse(String(postsTo('/messages')[0][1]?.body))).toEqual({ text: 'hello', when: 'queue' });
  });

  it('while the agent is busy, says when to deliver — queued, or interrupting', async () => {
    const { container } = render(<Composer thread="t1" chat="c1" running disabled={false} provider="deepseek" />);
    const type = (text: string) => fireEvent.change(container.querySelector('textarea')!, { target: { value: text } });

    // The default, as it always was: queue it, behind anything already waiting.
    type('hold on');
    fireEvent.click(screen.getByRole('button', { name: 'Send' }));
    await waitFor(() => expect(postsTo('/messages')).toHaveLength(1));
    expect(JSON.parse(String(postsTo('/messages')[0][1]?.body))).toEqual({ text: 'hold on', when: 'queue' });
    type('right now');
    fireEvent.click(screen.getByRole('button', { name: 'When this message enters' }));
    fireEvent.click(screen.getByRole('button', { name: /^Interrupt/ }));
    fireEvent.click(screen.getByRole('button', { name: 'Send' }));
    await waitFor(() => expect(postsTo('/messages')).toHaveLength(2));
    expect(JSON.parse(String(postsTo('/messages')[1][1]?.body))).toEqual({ text: 'right now', when: 'interrupt' });
  });

  it('puts an image into attachments/, shows it, and sends its path with the message', async () => {
    const { container } = render(<Composer thread="t1" chat="c1" running={false} disabled={false} provider="deepseek" />);
    const input = container.querySelector('input[type=file]')!;
    fireEvent.change(input, { target: { files: [file('shot.png')] } });
    await screen.findByLabelText('Files to send');
    expect(screen.getByText('The agent looks at the pictures with DeepSeek')).toBeInTheDocument();
    expect(screen.getByRole('img', { name: 'shot.png' })).toBeInTheDocument();
    fireEvent.change(container.querySelector('textarea')!, { target: { value: 'what is this?' } });
    expect(postsTo('/workspace/upload?name=shot.png')).toHaveLength(1);
    fireEvent.click(screen.getByRole('button', { name: 'Send' }));
    await waitFor(() => expect(postsTo('/messages')).toHaveLength(1));
    expect(JSON.parse(String(postsTo('/messages')[0][1]?.body))).toEqual({
      text: 'what is this?',
      attachments: ['attachments/shot.png'],
      when: 'queue',
    });
    // Sent: the chip is gone.
    await waitFor(() => expect(screen.queryByLabelText('Files to send')).not.toBeInTheDocument());
  });

  it('Enter cannot bypass a send that is shut: a held upload, or a closed thread', async () => {
    holdUpload = true;
    const { container, rerender } = render(<Composer thread="t1" chat="c1" running={false} disabled={false} provider="deepseek" />);
    const area = container.querySelector('textarea')!;
    fireEvent.change(container.querySelector('input[type=file]')!, { target: { files: [file('shot.png')] } });
    fireEvent.change(area, { target: { value: 'hello' } });
    // While the file is on its way the Send button waits, and Enter waits with it.
    fireEvent.keyDown(area, { key: 'Enter' });
    expect(postsTo('/messages')).toHaveLength(0);
    releaseUpload?.(new Response(JSON.stringify({ path: 'attachments/shot.png', size: 123 }), { status: 200 }));
    await screen.findByRole('img', { name: 'shot.png' });
    // A closed thread is shut the same way.
    rerender(<Composer thread="t1" chat="c1" running={false} disabled provider="deepseek" />);
    fireEvent.keyDown(area, { key: 'Enter' });
    expect(postsTo('/messages')).toHaveLength(0);
  });

  it('a failed post puts the untrimmed text and the attachments back, once each', async () => {
    holdPost = true;
    const { container } = render(
      <>
        <Composer thread="t1" chat="c1" running={false} disabled={false} provider="deepseek" />
        <Toasts />
      </>,
    );
    const area = container.querySelector('textarea')!;
    fireEvent.change(container.querySelector('input[type=file]')!, { target: { files: [file('shot.png')] } });
    await screen.findByRole('img', { name: 'shot.png' });
    fireEvent.change(area, { target: { value: '  what is this?  ' } });
    fireEvent.click(screen.getByRole('button', { name: 'Send' }));
    await waitFor(() => expect(postsTo('/messages')).toHaveLength(1));
    // While the post is in flight the operator attaches the same file again.
    fireEvent.change(container.querySelector('input[type=file]')!, { target: { files: [file('shot.png')] } });
    await screen.findByRole('img', { name: 'shot.png' });
    releasePost?.(new Response(JSON.stringify({ error: { message: 'the service refused' } }), { status: 500 }));
    await screen.findByText(/the service refused/);
    // The untrimmed text is back, and the chip came back exactly once.
    expect(area.value).toBe('  what is this?  ');
    expect(screen.getAllByRole('img', { name: 'shot.png' })).toHaveLength(1);
  });

  it('keeps the text copyable if the thread disappears while posting', async () => {
    holdPost = true;
    const { container, rerender } = render(<Composer thread="gone" chat="c1" running={false} disabled={false} provider="deepseek" />);
    fireEvent.change(container.querySelector('textarea')!, { target: { value: 'keep this' } });
    fireEvent.click(screen.getByRole('button', { name: 'Send' }));
    await waitFor(() => expect(postsTo('/messages')).toHaveLength(1));
    rerender(<UnsentDraft thread="gone" />);
    releasePost?.(new Response('{}', { status: 404 }));
    expect(await screen.findByRole('textbox', { name: 'Unsent draft' })).toHaveValue('keep this');
  });

  it('a failed post keeps the unsent text and any draft typed while it was in flight', async () => {
    holdPost = true;
    const { container } = render(
      <>
        <Composer thread="t1" chat="c1" running={false} disabled={false} provider="deepseek" />
        <Toasts />
      </>,
    );
    const area = container.querySelector('textarea')!;
    fireEvent.change(area, { target: { value: 'first' } });
    fireEvent.click(screen.getByRole('button', { name: 'Send' }));
    await waitFor(() => expect(postsTo('/messages')).toHaveLength(1));
    // A newer draft is typed while the post is still on the way.
    fireEvent.change(area, { target: { value: 'newer draft' } });
    releasePost?.(new Response(JSON.stringify({ error: { message: 'the service refused' } }), { status: 500 }));
    await screen.findByText(/the service refused/);
    // The unsent text first, then the newer draft: neither is lost.
    expect(area.value).toBe('first\nnewer draft');
  });

  it('expands the box for a long message, keeps focus, and resets on send', async () => {
    const { container } = render(<Composer thread="t1" chat="c1" running={false} disabled={false} provider="deepseek" />);
    const area = container.querySelector('textarea')!;
    // A short message has nothing to expand.
    fireEvent.change(area, { target: { value: 'short' } });
    expect(screen.queryByRole('button', { name: 'Expand message' })).not.toBeInTheDocument();
    // Three lines, and the toggle appears.
    fireEvent.change(area, { target: { value: 'one\ntwo\nthree' } });
    fireEvent.click(screen.getByRole('button', { name: 'Expand message' }));
    expect(area.style.minHeight).toBe('35dvh');
    // The caret stays in the box the toggle belongs to.
    expect(document.activeElement).toBe(area);
    // Collapsed again, the box shrinks back.
    fireEvent.click(screen.getByRole('button', { name: 'Collapse message' }));
    expect(area.style.minHeight).toBe('');
    // A long single line gets the toggle too.
    fireEvent.change(area, { target: { value: 'x'.repeat(251) } });
    fireEvent.click(screen.getByRole('button', { name: 'Expand message' }));
    // Shortened below the line while expanded, the box resets.
    fireEvent.change(area, { target: { value: 'short again' } });
    expect(screen.queryByRole('button', { name: 'Collapse message' })).not.toBeInTheDocument();
    expect(area.style.minHeight).toBe('');
    // Long again, expanded from scratch, and sending resets the box.
    fireEvent.change(area, { target: { value: 'one\ntwo\nthree' } });
    fireEvent.click(screen.getByRole('button', { name: 'Expand message' }));
    expect(area.style.minHeight).toBe('35dvh');
    fireEvent.click(screen.getByRole('button', { name: 'Send' }));
    await waitFor(() => expect(postsTo('/messages')).toHaveLength(1));
    expect(area.style.minHeight).toBe('');
  });

  it('sends an image with no words at all, once it has arrived', async () => {
    const { container } = render(<Composer thread="t1" chat="c1" running={false} disabled={false} provider="deepseek" />);
    fireEvent.change(container.querySelector('input[type=file]')!, { target: { files: [file('a.jpg', 'image/jpeg')] } });
    // While the image is still on its way up, the button waits.
    expect(screen.getByRole('button', { name: 'Send' })).toBeDisabled();
    await screen.findByRole('img', { name: 'a.jpg' });
    const send = screen.getByRole('button', { name: 'Send' });
    expect(send).not.toBeDisabled();
    fireEvent.click(send);
    await waitFor(() => expect(postsTo('/messages')).toHaveLength(1));
    expect(JSON.parse(String(postsTo('/messages')[0][1]?.body))).toEqual({ text: '', attachments: ['attachments/a.jpg'], when: 'queue' });
  });

  it('takes a pasted file of any kind, and names one it cannot picture', async () => {
    const { container } = render(
      <>
        <Composer thread="t1" chat="c1" running={false} disabled={false} provider="deepseek" />
        <Toasts />
      </>,
    );
    const area = container.querySelector('textarea')!;
    fireEvent.paste(area, { clipboardData: { files: [file('notes.txt', 'text/plain')] } });
    await screen.findByText('notes.txt');
    expect(postsTo('/workspace/upload?name=notes.txt')).toHaveLength(1);
    // No thumbnail for a file nobody can look at, and it still leaves when told.
    expect(screen.queryByRole('img', { name: 'notes.txt' })).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Remove notes.txt' }));
    await waitFor(() => expect(screen.queryByLabelText('Files to send')).not.toBeInTheDocument());
    fireEvent.paste(area, { clipboardData: { files: [file('shot.png')] } });
    await screen.findByRole('img', { name: 'shot.png' });
  });

  // The note about the agent's eyes is there for a picture, whatever else the chat has.
  it("says the agent will look, whatever the chat's tools", async () => {
    const { container } = render(<Composer thread="t1" chat="c1" running={false} disabled={false} provider="deepseek" />);
    fireEvent.change(container.querySelector('input[type=file]')!, { target: { files: [file('shot.png')] } });
    await screen.findByText('The agent looks at the pictures with DeepSeek');
  });

  describe('switching the server this thread asks', () => {
    const openPicker = () => fireEvent.click(screen.getByRole('button', { name: 'The server this thread asks' }));
    const chip = () => screen.getByRole('button', { name: 'The server this thread asks' });
    const type = (container: HTMLElement, text: string) =>
      fireEvent.change(container.querySelector('textarea')!, { target: { value: text } });

    it('points the thread at the picked server by name, and marks the service default', async () => {
      store.state = twoServers;
      render(
        <Composer
          thread="t1"
          chat="c1"
          running={false}
          disabled={false}
          provider="deepseek"
          onProviderChange={(name) => pointThreadAt('t1', name)}
        />,
      );
      openPicker();
      // The default is a concrete name wearing its mark — no "follow the service" fiction.
      expect(screen.getByText('default')).toBeInTheDocument();
      fireEvent.click(screen.getByRole('button', { name: /^local/ }));
      await waitFor(() => expect(patches).toEqual([{ provider: 'local' }]));
      await waitFor(() => expect(chip()).toHaveTextContent('local'));
    });

    it('puts the chip back when the service refuses, says why once, and keeps the draft', async () => {
      store.state = twoServers;
      patchReply = { status: 400, body: { error: { message: 'provider `local` no longer exists; choose another' } } };
      const { container } = render(
        <>
          <Composer
            thread="t1"
            chat="c1"
            running={false}
            disabled={false}
            provider="deepseek"
            onProviderChange={(name) => pointThreadAt('t1', name)}
          />
          <Toasts />
        </>,
      );
      type(container, 'draft in flight');
      openPicker();
      fireEvent.click(screen.getByRole('button', { name: /^local/ }));
      await screen.findByText(/no longer exists/);
      // The action reported it; the chip only moved back. One report, not two.
      expect(screen.getAllByText(/no longer exists/)).toHaveLength(1);
      await waitFor(() => expect(chip()).toHaveTextContent('deepseek'));
      expect(container.querySelector('textarea')!.value).toBe('draft in flight');
    });

    it('shuts the send while a change is on the way, and ignores a second pick', async () => {
      store.state = twoServers;
      holdPatch = true;
      const { container } = render(
        <Composer
          thread="t1"
          chat="c1"
          running={false}
          disabled={false}
          provider="deepseek"
          onProviderChange={(name) => pointThreadAt('t1', name)}
        />,
      );
      type(container, 'hello');
      openPicker();
      fireEvent.click(screen.getByRole('button', { name: /^local/ }));
      await waitFor(() => expect(patches).toHaveLength(1));
      // While it is on the way the send is shut, and a second pick cannot race the first:
      // the pick closed the menu with its choice, so the second one reopens it.
      expect(screen.getByRole('button', { name: 'Send' })).toBeDisabled();
      openPicker();
      fireEvent.click(screen.getByRole('button', { name: /^deepseek/ }));
      expect(patches).toHaveLength(1);
      releasePatch?.(new Response('{}', { status: 200 }));
      await waitFor(() => expect(screen.getByRole('button', { name: 'Send' })).not.toBeDisabled());
      await waitFor(() => expect(chip()).toHaveTextContent('local'));
    });

    it('marks a pick made mid-turn for the next one, and keeps the mark when the record confirms', async () => {
      store.state = twoServers;
      const { rerender } = render(
        <Composer
          thread="t1"
          chat="c1"
          running
          disabled={false}
          provider="deepseek"
          onProviderChange={(name) => pointThreadAt('t1', name)}
        />,
      );
      openPicker();
      fireEvent.click(screen.getByRole('button', { name: /^local/ }));
      await waitFor(() => expect(patches).toHaveLength(1));
      await screen.findByText(/next turn/);
      // The service's answer lands as the thread's record while the turn still runs on the
      // server it started with: the mark stands until the turn ends.
      rerender(<Composer thread="t1" chat="c1" running disabled={false} provider="local" />);
      expect(screen.getByText(/next turn/)).toBeInTheDocument();
      // The next turn simply starts on it.
      rerender(<Composer thread="t1" chat="c1" running={false} disabled={false} provider="local" />);
      expect(screen.queryByText(/next turn/)).not.toBeInTheDocument();
    });

    it('refuses to send a thread that has chosen no server, and says so on the chip', () => {
      const { container } = render(<Composer thread="t1" chat="c1" running={false} disabled={false} provider={null} />);
      expect(screen.getByText(/no model — choose one/)).toBeInTheDocument();
      type(container, 'hello');
      expect(screen.getByRole('button', { name: 'Send' })).toBeDisabled();
    });

    it('says the server a thread names is gone, and shuts the send', () => {
      const { container } = render(<Composer thread="t1" chat="c1" running={false} disabled={false} provider="retired" />);
      expect(screen.getByText(/gone/)).toBeInTheDocument();
      type(container, 'hello');
      expect(screen.getByRole('button', { name: 'Send' })).toBeDisabled();
    });
  });
});
