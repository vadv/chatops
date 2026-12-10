// A container's logs in the dock (§3): what the container row asks for, and the one thing the
// dock shows instead of a shell.
import { cleanup, render, screen, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { api } from '../../lib/api';
import { ContainerLogs } from './ContainerLogs';

vi.mock('../../lib/api', () => ({ api: { containerLogs: vi.fn() } }));

beforeEach(() => localStorage.clear());
afterEach(cleanup);

describe('container logs', () => {
  it('shows what the container printed and keeps asking while it is open', async () => {
    vi.mocked(api.containerLogs).mockResolvedValue({ name: 'shell-test', logs: 'booted\nlistening on :5432' } as never);
    render(<ContainerLogs chat="c1" name="shell-test" paused={false} />);
    await waitFor(() => expect(screen.getByRole('log').textContent).toContain('listening on :5432'));
    expect(api.containerLogs).toHaveBeenCalledWith('c1', 'shell-test', 400);
  });

  it('stops asking while the dock has it paused', async () => {
    vi.mocked(api.containerLogs).mockResolvedValue({ name: 'shell-test', logs: 'x' } as never);
    const { rerender } = render(<ContainerLogs chat="c1" name="shell-test" paused={false} />);
    await waitFor(() => expect(api.containerLogs).toHaveBeenCalledTimes(1));
    rerender(<ContainerLogs chat="c1" name="shell-test" paused />);
    vi.mocked(api.containerLogs).mockClear();
    await new Promise((r) => setTimeout(r, 60));
    expect(api.containerLogs).not.toHaveBeenCalled();
  });

  it('says so when the container has printed nothing', async () => {
    vi.mocked(api.containerLogs).mockResolvedValue({ name: 'shell-test', logs: '' } as never);
    render(<ContainerLogs chat="c1" name="shell-test" paused={false} />);
    await waitFor(() => expect(screen.getByRole('log').textContent).toBe('Nothing printed yet.'));
  });

  it('asks for the other container when the name changes', async () => {
    vi.mocked(api.containerLogs).mockResolvedValue({ name: 'postgres', logs: 'ready' } as never);
    const { rerender } = render(<ContainerLogs chat="c1" name="shell-test" paused={false} />);
    await waitFor(() => expect(api.containerLogs).toHaveBeenCalledWith('c1', 'shell-test', 400));
    rerender(<ContainerLogs chat="c1" name="postgres" paused={false} />);
    await waitFor(() => expect(api.containerLogs).toHaveBeenCalledWith('c1', 'postgres', 400));
  });
});
