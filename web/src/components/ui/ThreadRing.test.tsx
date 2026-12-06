import { render } from '@testing-library/react';
import { expect, it } from 'vitest';
import type { ThreadMeta } from '../../lib/types';
import { ThreadRing } from './ThreadRing';

const thread = (id: string, patch: Partial<ThreadMeta> = {}): ThreadMeta => ({
  id,
  chat: 'c1',
  title: id,
  status: 'idle',
  created: '',
  updated: '',
  digest_upto: 0,
  last_error: null,
  queue: [],
  blocks: 0,
  last_seq: 40,
  provider: null,
  ...patch,
});
const arcs = (container: HTMLElement) =>
  [...container.querySelectorAll<SVGCircleElement>('circle.ring-arc')].map((c) => [...c.classList].join(' ').replace('ring-arc ', ''));

it('one arc per open thread, the urgent ones first from the top', () => {
  const { container } = render(
    <ThreadRing
      seen={{ idle: 40, running: 40, error: 40 }}
      threads={[
        thread('idle'),
        thread('running', { status: 'running' }),
        thread('gone', { status: 'closed' }),
        thread('error', { last_error: 'x' }),
      ]}
    />,
  );
  const circles = [...container.querySelectorAll<SVGCircleElement>('circle.ring-arc')];
  expect(arcs(container)).toEqual(['error', 'running', 'idle']);
  // Three arcs share the ring with a gap between them, the first starting at twelve o'clock.
  expect(circles[0]!.getAttribute('stroke-dashoffset')).toBe('0');
  expect(Number(circles[1]!.getAttribute('stroke-dashoffset'))).toBeCloseTo(-33.33, 1);
  expect(container.querySelector('.ring-badge')).toBeNull();
});

it('the badge counts the threads with news', () => {
  const { container } = render(
    <ThreadRing
      seen={{ a: 40, b: 40 }}
      threads={[thread('a'), thread('b'), thread('c'), thread('d'), thread('e', { status: 'closed' })]}
    />,
  );
  expect(container.querySelector('.ring-badge')!.textContent).toBe('2');
  expect(arcs(container)).toEqual(['unread', 'unread', 'idle', 'idle']);
});

it('a chat with nothing open shows an empty ring', () => {
  const { container } = render(<ThreadRing seen={{}} threads={[thread('gone', { status: 'closed' })]} />);
  expect(arcs(container)).toEqual(['idle']);
  expect(container.querySelector('circle')!.getAttribute('stroke-dasharray')).toBeNull();
});
