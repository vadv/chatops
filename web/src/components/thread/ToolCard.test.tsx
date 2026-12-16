// A tool call as a card: open to show input and output, and — for a command the agent
// ran in a container — a way to take it to a shell of that container.

import { fireEvent, render, screen } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import type { ToolBlock, ToolPart } from '../../lib/types';
import { ToolCard } from './ToolCard';

const openDock = vi.hoisted(() => vi.fn());
vi.mock('../../lib/terminals', () => ({ openDock }));

const TS = '2026-12-01T10:00:00.000Z';
const call = (over: Partial<ToolPart>): ToolPart => ({ t: 'tool', id: 'call_1', name: 'container_exec', args: '{}', input: null, ...over });
const done = (over: Partial<ToolBlock> = {}): ToolBlock => ({
  seq: 3,
  kind: 'tool',
  ts: TS,
  call: 'call_1',
  name: 'n',
  ok: true,
  ms: 12,
  output: 'out',
  complete: true,
  ...over,
});

const paste = () => screen.queryByRole('button', { name: /Paste into a shell/ });

describe('ToolCard', () => {
  it('is folded until opened, then shows the input and the output', () => {
    render(
      <ToolCard
        part={call({ args: '{"path":"notes.md"}', input: { path: 'notes.md' } })}
        streaming={false}
        result={done({ output: 'the note' })}
      />,
    );
    expect(screen.getByRole('button', { expanded: false })).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { expanded: false }));
    expect(screen.getByText('the note')).toBeInTheDocument();
    expect(screen.getByText('12 ms')).toBeInTheDocument();
  });

  it('offers to take the agent’s command to a shell of its container, pasted not run', () => {
    render(
      <ToolCard
        part={call({ name: 'container_exec', args: '{"script":"ls -la"}', input: { name: 'ubuntu', script: 'ls -la' } })}
        streaming={false}
        result={done()}
        chat="c1"
      />,
    );
    fireEvent.click(screen.getByRole('button', { expanded: false }));
    const button = paste()!;
    expect(button).toHaveAttribute('aria-label', 'Paste into a shell in ubuntu');
    fireEvent.click(button);
    expect(openDock).toHaveBeenCalledWith('c1', 'ubuntu', 'ls -la');
  });

  it('names the agent’s own container when the call named none, and takes a one-line command too', () => {
    render(
      <ToolCard
        part={call({ args: '{"command":"uname -a"}', input: { command: 'uname -a' } })}
        streaming={false}
        result={done()}
        chat="c1"
      />,
    );
    fireEvent.click(screen.getByRole('button', { expanded: false }));
    fireEvent.click(paste()!);
    expect(openDock).toHaveBeenCalledWith('c1', 'workspace', 'uname -a');
  });

  it('offers nothing of the kind for other tools, or without a chat, or without anything to run', () => {
    const { rerender } = render(
      <ToolCard part={call({ name: 'container_list', input: {} })} streaming={false} result={done()} chat="c1" />,
    );
    fireEvent.click(screen.getByRole('button', { expanded: false }));
    expect(paste()).not.toBeInTheDocument();
    rerender(<ToolCard part={call({ input: { command: 'true' } })} streaming={false} result={done()} />);
    expect(paste()).not.toBeInTheDocument();
    rerender(<ToolCard part={call({ input: {} })} streaming={false} result={done()} chat="c1" />);
    expect(paste()).not.toBeInTheDocument();
  });

  it('shows an error as an error', () => {
    render(<ToolCard part={call({})} streaming={false} result={done({ ok: false, output: 'no such container' })} />);
    expect(screen.getByText(/error · 12 ms/)).toBeInTheDocument();
    // And opens itself, so the error is not hidden.
    expect(screen.getByText('no such container')).toBeInTheDocument();
  });

  it('makes the addresses in an output into links', async () => {
    const { container } = render(
      <ToolCard
        part={call({ name: 'web_search', args: '{}', input: {} })}
        streaming={false}
        result={done({ output: '1. Rust\n   https://doc.rust-lang.org/book\n   the book' })}
      />,
    );
    fireEvent.click(screen.getByRole('button', { expanded: false }));
    const link = container.querySelector('.fold-pre a')!;
    expect(link).toHaveAttribute('href', 'https://doc.rust-lang.org/book');
    expect(link).toHaveAttribute('target', '_blank');
    expect(link).toHaveAttribute('rel', 'noopener noreferrer');
  });
  it('keeps a call whose result block is still open working', () => {
    render(<ToolCard part={call({})} streaming={false} turnRunning result={done({ complete: false })} />);
    expect(screen.queryByText('interrupted')).toBeNull();
    expect(document.querySelector('.tool.running')).not.toBeNull();
  });

  it('shows a live script without offering to paste an incomplete command', () => {
    const part = call({ args: '{"name":"ubuntu","script":"echo hello\\necho wo' });
    const { container, rerender } = render(<ToolCard part={part} streaming turnRunning chat="c" />);
    expect(screen.getByText('generating')).toBeInTheDocument();
    expect(container.querySelector('.tool-hint')).toHaveTextContent('ubuntu $ echo hello');
    expect(container.querySelector('.writing')?.textContent).toBe('echo hello\necho wo');
    expect(paste()).toBeNull();
    fireEvent.click(screen.getByRole('button', { expanded: true }));
    const ready = call({ input: { name: 'ubuntu', script: 'echo hello\necho world' }, ms: 20 });
    rerender(<ToolCard part={ready} streaming turnRunning result={done({ complete: false })} liveText="output" />);
    expect(screen.getByRole('button', { expanded: false })).toBeInTheDocument();
  });

  it('opens slow calls without waiting for stdout, then folds successful calls unless pinned', () => {
    const part = call({ input: { command: 'pwd' } });
    const { rerender } = render(
      <ToolCard part={part} streaming turnRunning result={done({ complete: false, ts: new Date(Date.now() - 3000).toISOString() })} />,
    );
    expect(screen.getByRole('button', { expanded: true })).toHaveTextContent('$ pwd');
    rerender(<ToolCard part={part} streaming turnRunning result={done()} />);
    expect(screen.getByRole('button', { expanded: false })).toBeInTheDocument();
    expect(screen.queryByText('generating')).toBeNull();
  });

  // The stopwatch of a call with no result is always zero, so a call that lost its result
  // block used to sit at 00:00.0 with a spinner forever — and it kept doing so when the
  // thread ran a later turn, which is what the operator saw after a restart.
  it('shows a call left without a result as interrupted, even on a thread that runs again', () => {
    for (const turnRunning of [false, true]) {
      const { unmount } = render(<ToolCard part={call({})} streaming={false} turnRunning={turnRunning} />);
      expect(screen.getByText('interrupted')).toBeInTheDocument();
      expect(screen.queryByText('00:00.0')).toBeNull();
      expect(document.querySelector('.tool.running')).toBeNull();
      expect(document.querySelector('.tool.interrupted')).not.toBeNull();
      unmount();
    }
  });
  it('a question reads as a question, not as its arguments and a message to nobody', () => {
    render(
      <ToolCard
        part={call({
          name: 'wait_for_user',
          args: '{"question":"Куда идём?","choices":[{"id":"a","title":"Вперёд"}]}',
          input: {
            question: 'Куда идём?',
            choices: [
              { id: 'a', title: 'Вперёд' },
              { id: 'b', title: 'Стоп' },
            ],
          },
        })}
        streaming={false}
        result={done({ output: 'The question is recorded. This turn is waiting for the operator.' })}
        waiting
      />,
    );
    fireEvent.click(screen.getByRole('button', { expanded: false }));
    // The record is the question and the choices on offer.
    // Once in the card's headline, once in the question itself.
    expect(screen.getAllByText('Куда идём?').length).toBeGreaterThan(0);
    expect(screen.getByText('Вперёд')).toBeInTheDocument();
    expect(screen.getByText('Стоп')).toBeInTheDocument();
    // Not the raw arguments, and not the line the tool says back to the model.
    expect(screen.queryByText(/"question"/)).not.toBeInTheDocument();
    expect(screen.queryByText(/The question is recorded/)).not.toBeInTheDocument();
    expect(screen.getByText('waiting for your answer')).toBeInTheDocument();
  });

  it('does not call a question answered after its pending state clears', () => {
    render(
      <ToolCard
        part={call({ name: 'wait_for_user', args: '{"question":"Continue?"}', input: { question: 'Continue?' } })}
        streaming={false}
        result={done({ output: 'The question is recorded.' })}
      />,
    );
    fireEvent.click(screen.getByRole('button', { expanded: false }));
    expect(screen.getByText('question recorded')).toBeInTheDocument();
    expect(screen.queryByText('answered')).toBeNull();
    expect(screen.queryByText('waiting for your answer')).toBeNull();
  });
  it('reads the exit code of a shell call out of its output, and keeps it out of the body', () => {
    const { container } = render(
      <ToolCard
        part={call({ args: '{"script":"false"}', input: { name: 'w', script: 'false' } })}
        streaming={false}
        result={done({ output: 'exit code 7 · 1.1 s\nboom' })}
      />,
    );
    // The call itself succeeded, so this is the only place a failed command can show.
    expect(screen.getByText('exit 7')).toBeInTheDocument();
    expect(screen.getByText('exit 7').closest('.tool-state')).not.toHaveTextContent('boom');
    expect(container.textContent).not.toContain('exit code 7');
  });

  it('leaves a zero exit looking like the success it is', () => {
    render(
      <ToolCard
        part={call({ args: '{}', input: { name: 'w', script: 'true' } })}
        streaming={false}
        result={done({ output: 'exit code 0 · 0.1 s\n' })}
      />,
    );
    expect(screen.getByText('exit 0')).toBeInTheDocument();
  });

  it('shows a script as code in its own language, and the rest behind a link', () => {
    const { container } = render(
      <ToolCard
        part={call({ args: '{}', input: { name: 'w', script: Array.from({ length: 20 }, (_, i) => `line ${i}`).join('\n') } })}
        streaming={false}
        result={done({ output: 'exit code 0 · 0.1 s' })}
      />,
    );
    fireEvent.click(screen.getByRole('button', { expanded: false }));
    const pre = container.querySelector('.fold-pre.code')!;
    expect(pre).toHaveTextContent('line 0');
    expect(pre).not.toHaveTextContent('line 19');
    // 20 lines, twelve shown.
    expect(screen.getByRole('button', { name: '8 more' })).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: '8 more' }));
    expect(container.querySelector('.fold-pre.code')).toHaveTextContent('line 19');
  });

  it('reads the arguments per tool, and keeps the JSON behind a link', () => {
    const { container } = render(
      <ToolCard
        part={call({ name: 'workspace_grep', args: '{"query":"TODO"}', input: { query: 'TODO', path: 'src' } })}
        streaming={false}
        result={done({ output: 'src/a.ts:1: TODO' })}
      />,
    );
    fireEvent.click(screen.getByRole('button', { expanded: false }));
    expect(container.querySelector('.args')!.textContent).toBe('queryTODOpathsrc');
    expect(container.textContent).not.toContain('{"query"');
    fireEvent.click(screen.getByRole('button', { name: 'as it was sent' }));
    expect(container.textContent).toContain('"query": "TODO"');
  });

  it('counts an output in lines, not in characters', () => {
    render(
      <ToolCard
        part={call({ name: 'memory_read', args: '{}', input: { path: 'a.md' } })}
        streaming={false}
        result={done({ output: 'one line' })}
      />,
    );
    fireEvent.click(screen.getByRole('button', { expanded: false }));
    expect(screen.getByText('1 line')).toBeInTheDocument();
  });
});
