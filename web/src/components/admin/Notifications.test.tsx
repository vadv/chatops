import { fireEvent, render, screen } from '@testing-library/react';
import { beforeEach, expect, it, vi } from 'vitest';
import { api } from '../../lib/api';
import { notificationStatus } from '../../lib/notifications';
import { Notifications } from './Notifications';

vi.mock('../../lib/api', () => ({
  api: { pushConfig: vi.fn(), savePushEvents: vi.fn() },
  messageOf: (error: unknown) => (error instanceof Error ? error.message : String(error)),
}));
vi.mock('../../lib/notifications', () => ({
  notificationStatus: vi.fn(),
  enableNotifications: vi.fn(),
  disableNotifications: vi.fn(),
}));

beforeEach(() => {
  vi.mocked(notificationStatus).mockResolvedValue({ supported: true, permission: 'granted', subscribed: true });
  vi.mocked(api.pushConfig).mockResolvedValue({
    available: true,
    public_key: 'key',
    error: null,
    events: { finished: true, failed: true, waiting: true, agent: true },
  });
  vi.mocked(api.savePushEvents).mockImplementation(() => Promise.resolve());
});

it('the event checkboxes save one global choice for every browser', async () => {
  render(<Notifications />);
  const finished = await screen.findByRole('checkbox', { name: 'Turn finished' });
  fireEvent.click(finished);
  expect(api.savePushEvents).toHaveBeenCalledWith({ finished: false, failed: true, waiting: true, agent: true });
  expect(finished).not.toBeChecked();
  expect(screen.getByText('Send to all browsers')).toBeInTheDocument();
  await vi.waitFor(() => expect(screen.getByRole('button', { name: 'Disable on this browser' })).toBeEnabled());
});
