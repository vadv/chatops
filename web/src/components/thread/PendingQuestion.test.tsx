import { fireEvent, render, screen } from '@testing-library/react';
import { expect, it, vi } from 'vitest';
import { api } from '../../lib/api';
import { PendingQuestionCard } from './PendingQuestion';

vi.mock('../../lib/api', () => ({
  api: { answerQuestion: vi.fn().mockImplementation(() => Promise.resolve({ answered: true })) },
  messageOf: (error: unknown) => String(error),
}));
vi.mock('../../lib/toasts', () => ({ toast: vi.fn() }));

it('answers the pending question through the same endpoint as a push action', () => {
  render(
    <PendingQuestionCard
      thread="t1"
      pending={{
        id: 'q1',
        question: 'Start the VPN client?',
        expires: '2099-01-01T00:00:00.000Z',
        choices: [
          { id: 'approve', title: 'Approve' },
          { id: 'deny', title: 'Deny' },
        ],
      }}
    />,
  );
  fireEvent.click(screen.getByRole('button', { name: 'Approve' }));
  expect(api.answerQuestion).toHaveBeenCalledWith('t1', 'q1', 'approve');
});
