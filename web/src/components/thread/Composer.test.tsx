// The composer as the operator uses it for files: attached into the chat's
// attachments/, shown as chips, sent with the message by path.

import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { Toasts } from '../Toasts';
import { store, type State } from '../../lib/store';
import { Composer } from './Composer';

// A service with a server on it and one preselected: the composer refuses to send a thread that
// has nowhere to ask, so a test that sends needs one.
const withService = {
  ...store.state,
  providers: { default: 'deepseek', providers: [{ name: 'deepseek', model: 'deepseek-chat', key_hint: 'ab12' }] },
} as State;

type Call = [RequestInfo | URL, RequestInit | undefined];
const calls = () => (fetch as unknown as { mock: { calls: Call[] } }).mock.calls;
const postsTo = (suffix: string) => calls().filter(([u, i]) => i?.method === 'POST' && String(u).endsWith(suffix));

beforeEach(() => {
  localStorage.setItem('chat.key', 'k');
  store.state = withService;
  vi.stubGlobal(
    'fetch',
    vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      const upload = url.match(/\/workspace\/upload\?name=(.+)$/);
      if (init?.method === 'POST' && upload) {
        return new Response(JSON.stringify({ path: `attachments/${upload[1]}`, size: 123 }), { status: 200 });
      }
      if (init?.method === 'POST' && url.endsWith('/messages')) {
        return new Response(JSON.stringify({ queued: false, id: 'm1' }), { status: 202 });
      }
      throw new Error(`unexpected ${init?.method ?? 'GET'} ${url}`);
    }),
  );
});

afterEach(() => vi.unstubAllGlobals());

const file = (name: string, type = 'image/png') => new File([new Uint8Array([1, 2, 3])], name, { type });

describe('Composer with attachments', () => {
  it('sends the text alone when nothing is attached', async () => {
    const { container } = render(<Composer thread="t1" chat="c1" running={false} disabled={false} />);
    fireEvent.change(container.querySelector('textarea')!, { target: { value: 'hello' } });
    fireEvent.click(screen.getByRole('button', { name: 'Send' }));
    await waitFor(() => expect(postsTo('/messages')).toHaveLength(1));
    expect(JSON.parse(String(postsTo('/messages')[0][1]?.body))).toEqual({ text: 'hello', when: 'queue' });
  });

  it('while the agent is busy, says when to deliver — queued, or interrupting', async () => {
    const { container } = render(<Composer thread="t1" chat="c1" running disabled={false} />);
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
    const { container } = render(<Composer thread="t1" chat="c1" running={false} disabled={false} />);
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

  it('sends an image with no words at all, once it has arrived', async () => {
    const { container } = render(<Composer thread="t1" chat="c1" running={false} disabled={false} />);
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
        <Composer thread="t1" chat="c1" running={false} disabled={false} />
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
    const { container } = render(<Composer thread="t1" chat="c1" running={false} disabled={false} />);
    fireEvent.change(container.querySelector('input[type=file]')!, { target: { files: [file('shot.png')] } });
    await screen.findByText('The agent looks at the pictures with DeepSeek');
  });
});
