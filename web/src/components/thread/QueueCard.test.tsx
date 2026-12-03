import { describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen } from '@testing-library/react';
import type { Queued } from '../../lib/types';
import { QueueCard } from './QueueCard';

const item = (over: Partial<Queued> = {}): Queued => ({
  id: 'q1',
  ts: '2026-11-30T10:00:00.000Z',
  text: 'check the pods',
  ...over,
});

const two = [item(), item({ id: 'q2', text: 'then tail the logs', when: 'interrupt' })];

describe('QueueCard', () => {
  it('shows how many are waiting, and disappears when none are', () => {
    const { unmount } = render(<QueueCard queue={two} onCancel={() => {}} onWithdraw={() => {}} />);
    expect(screen.getByText('2 messages queued')).toBeInTheDocument();
    expect(screen.getByText('check the pods')).toBeInTheDocument();
    unmount();
    const { container } = render(<QueueCard queue={[]} onCancel={() => {}} onWithdraw={() => {}} />);
    expect(container).toBeEmptyDOMElement();
  });

  it('says which one goes next, and which one cuts in front', () => {
    render(<QueueCard queue={two} onCancel={() => {}} onWithdraw={() => {}} />);
    // Order is the whole promise, so it has to be readable without counting colours.

    expect(screen.getByText('next')).toBeInTheDocument();
    expect(screen.getByText('cuts in front')).toBeInTheDocument();
    expect(screen.getByText('stops the running turn')).toBeInTheDocument();
  });

  it('says when a message comes from a schedule rather than a person', () => {
    render(<QueueCard queue={[item({ job: { id: 'j1', name: 'nightly' } })]} onCancel={() => {}} onWithdraw={() => {}} />);
    expect(screen.getByText('nightly')).toBeInTheDocument();
  });

  it('shows the files it carries', () => {
    render(<QueueCard queue={[item({ attachments: ['attachments/shot.png'] })]} onCancel={() => {}} onWithdraw={() => {}} />);
    expect(screen.getByText('shot.png')).toBeInTheDocument();
  });

  it('drops a message, and takes one back to the composer', () => {
    const onCancel = vi.fn();
    const onWithdraw = vi.fn();
    render(<QueueCard queue={two} onCancel={onCancel} onWithdraw={onWithdraw} />);
    fireEvent.click(screen.getAllByRole('button', { name: 'Drop it' })[0]);
    expect(onCancel).toHaveBeenCalledWith('q1');
    fireEvent.click(screen.getAllByRole('button', { name: 'Take it back' })[1]);
    expect(onWithdraw).toHaveBeenCalledWith(two[1]);
  });

  it('folds away, and stops being read out while folded', () => {
    render(<QueueCard queue={two} onCancel={() => {}} onWithdraw={() => {}} />);
    const head = screen.getByRole('button', { name: /queued/ });
    expect(head).toHaveAttribute('aria-expanded', 'true');
    fireEvent.click(head);
    expect(head).toHaveAttribute('aria-expanded', 'false');
    // Our Collapsible folds with a grid row and aria-hidden, so the rows stay in the
    // DOM; what must change is that assistive tech stops reading them.
    expect(document.querySelector('.collapse')).toHaveAttribute('aria-hidden', 'true');
  });
});
