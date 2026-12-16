import { fireEvent, render, screen } from '@testing-library/react';
import { expect, it } from 'vitest';
import { resultsByCall, ThreadStore } from '../../lib/thread';
import type { AssistantBlock } from '../../lib/types';
import { AssistantStep } from './AssistantStep';

it('keeps the command visible through a streamed batch, execution, and completion', () => {
  const store = new ThreadStore('t');
  const ts = new Date().toISOString();
  const emit = (type: string, data: object) => store.apply({ type, n: 1, ...data });
  const step = () => {
    const { blocks, live } = store.getSnapshot();
    return (
      <AssistantStep
        block={blocks[0] as AssistantBlock}
        results={resultsByCall(blocks)}
        liveOutput={live}
        turnRunning
        showThinking={false}
      />
    );
  };
  const assistant = { seq: 1, kind: 'assistant', complete: false, ts, parts: [] };
  emit('block_start', assistant);
  const start = { t: 'tool', name: 'container_exec', id: 'a', args: '', input: {}, ms: null };
  emit('part_start', { seq: 1, part: 0, part_data: start });
  emit('delta', { seq: 1, part: 0, text: '{"name":"ubuntu","script":"pwd' });
  const { container, rerender } = render(step());
  fireEvent.click(screen.getByRole('button', { name: /ubuntu \$ pwd/, expanded: false }));
  const first = { ...start, input: { name: 'ubuntu', script: 'pwd' }, args: '{"name":"ubuntu","script":"pwd"}', ms: 9 };
  emit('part_end', { seq: 1, part: 0, ms: 9, part_data: first });
  emit('part_start', { seq: 1, part: 1, part_data: { ...start, name: 'workspace_write', id: 'b' } });
  emit('delta', { seq: 1, part: 1, text: '{"path":"hello.md","content":"hello' });
  rerender(step());
  expect(screen.queryByText('interrupted')).toBeNull();
  expect(screen.getByText('ready')).toBeInTheDocument();
  expect(container.querySelector('.writing')).toHaveTextContent('hello');
  const second = { ...start, name: 'workspace_write', id: 'b', input: { path: 'hello.md', content: 'hello' }, ms: 10 };
  emit('part_end', { seq: 1, part: 1, ms: 10, part_data: second });
  const tool = { kind: 'tool', seq: 2, call: 'a', name: first.name, ts, complete: false, output: '' };
  emit('block_start', tool);
  emit('block_start', { ...tool, seq: 3, call: 'b', name: second.name });
  emit('tool_output', { seq: 2, delta: '/home/agent' });
  rerender(step());
  expect(container.querySelectorAll('.tool.running')).toHaveLength(2);
  expect(screen.getByRole('button', { name: /ubuntu \$ pwd/, expanded: true })).toBeInTheDocument();
  expect(container.querySelector('.tool-pre.live')).toHaveTextContent('/home/agent');
  emit('block_end', { ...tool, complete: true, ok: true, output: '/home/agent' });
  emit('block_end', { ...tool, seq: 3, call: 'b', name: second.name, complete: true, ok: true });
  emit('block_end', { ...assistant, complete: true, parts: [first, second] });
  rerender(step());
  expect(screen.getByRole('button', { name: /ubuntu \$ pwd/, expanded: true })).toBeInTheDocument();
  expect(screen.getByRole('button', { name: /workspace_write/, expanded: false })).toBeInTheDocument();
});
