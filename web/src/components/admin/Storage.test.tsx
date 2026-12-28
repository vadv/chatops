import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { beforeEach, expect, it, vi } from 'vitest';
import { api } from '../../lib/api';
import { confirm } from '../../lib/confirm';
import { Storage } from './Storage';

vi.mock('../../lib/api', () => ({
  api: {
    storage: vi.fn(),
    emptyTrash: vi.fn(),
    deleteChatAttachments: vi.fn(),
  },
  messageOf: (error: unknown) => String(error),
}));
vi.mock('../../lib/confirm', () => ({ confirm: vi.fn() }));
vi.mock('../../lib/toasts', () => ({ toast: vi.fn() }));

beforeEach(() => {
  vi.clearAllMocks();
  vi.mocked(api.storage).mockResolvedValue({
    trash: { items: 3, bytes: 1024 },
    chats: [{ id: 'c1', title: 'Router', items: 2, bytes: 4096 }],
  });
  vi.mocked(api.emptyTrash).mockResolvedValue({ removed: 3 });
  vi.mocked(api.deleteChatAttachments).mockResolvedValue({ removed: 2 });
  vi.mocked(confirm).mockResolvedValue(true);
});

it('says what it will take and asks before taking it', async () => {
  render(<Storage />);
  await screen.findByText('3 entries · 1.0 kB');
  expect(screen.getByText('2 files · 4.1 kB')).toBeInTheDocument();

  fireEvent.click(screen.getByRole('button', { name: 'Empty' }));
  await waitFor(() => expect(api.emptyTrash).toHaveBeenCalledOnce());
  expect(vi.mocked(confirm).mock.calls[0][0]).toContain('go for good');

  fireEvent.click(screen.getByRole('button', { name: 'Remove' }));
  await waitFor(() => expect(api.deleteChatAttachments).toHaveBeenCalledWith('c1'));
  expect(vi.mocked(confirm).mock.calls[1][0]).toContain('Router');
});

it('emptying reads the trash again before it asks, and promises no count', async () => {
  vi.mocked(api.storage)
    .mockResolvedValueOnce({ trash: { items: 3, bytes: 1024 }, chats: [] } as never)
    .mockResolvedValue({ trash: { items: 5, bytes: 2048 }, chats: [] } as never);
  render(<Storage />);
  await screen.findByText('3 entries · 1.0 kB');
  fireEvent.click(screen.getByRole('button', { name: 'Empty' }));
  await screen.findByText('5 entries · 2.0 kB');
  expect(vi.mocked(api.storage).mock.invocationCallOrder[1]).toBeLessThan(vi.mocked(confirm).mock.invocationCallOrder[0]);
  // What goes is everything in the trash as of the moment, not what the row happened to show.
  expect(vi.mocked(confirm).mock.calls[0][0]).toMatch(/go for good/);
  expect(vi.mocked(confirm).mock.calls[0][0]).not.toMatch(/\d/);
  await waitFor(() => expect(api.emptyTrash).toHaveBeenCalledOnce());
});

it('a refused confirmation removes nothing', async () => {
  vi.mocked(confirm).mockResolvedValue(false);
  render(<Storage />);
  await screen.findByRole('button', { name: 'Empty' });
  fireEvent.click(screen.getByRole('button', { name: 'Empty' }));
  await waitFor(() => expect(confirm).toHaveBeenCalledOnce());
  expect(api.emptyTrash).not.toHaveBeenCalled();
});
