// The chip that admits the screen may be behind the service. Its whole value is in what it shows
// at the moment the operator has to decide whether to trust what they are looking at.

import { render, screen } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import { store } from '../lib/store';
import { FreshnessChip } from './FreshnessChip';

vi.mock('../lib/notifications', () => ({ notificationStatus: vi.fn() }));
vi.mock('../lib/toasts', () => ({ toast: vi.fn() }));
vi.mock('../lib/router', () => ({ navigate: vi.fn() }));

const READ = Date.parse('2026-01-01T14:32:00.000Z');

describe('FreshnessChip', () => {
  it('says nothing while the stream is connected', () => {
    store.state = { ...store.state, stream: { up: true, changedAt: Date.now(), readAt: READ } };
    const { container } = render(<FreshnessChip />);
    expect(container.textContent).toBe('');
  });

  it('counts a fresh drop as a reconnect', () => {
    store.state = { ...store.state, stream: { up: false, changedAt: Date.now() - 20_000, readAt: READ } };
    render(<FreshnessChip />);
    expect(screen.getByRole('status').textContent).toMatch(/reconnecting \d/);
  });

  it('names the age of the data once the stream has been down for a while', () => {
    store.state = { ...store.state, stream: { up: false, changedAt: Date.now() - 5 * 60_000, readAt: READ } };
    render(<FreshnessChip />);
    expect(screen.getByRole('status').textContent).toContain('data from 14:32');
    expect(screen.getByRole('button', { name: 'Reload' })).toBeTruthy();
  });
});
