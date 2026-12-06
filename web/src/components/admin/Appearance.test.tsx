// The picker shows every family as it looks in the scheme in force, and picks one.

import { fireEvent, render, screen } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import { mockMedia } from '../../test/media';
import { setPalette } from '../../lib/theme';
import { Appearance } from './Appearance';

vi.mock('./Notifications', () => ({ Notifications: () => null }));

afterEach(() => {
  localStorage.clear();
  delete document.documentElement.dataset.palette;
});

it('offers a card per palette, the chosen one marked, and the choice lands on the page', () => {
  window.matchMedia = mockMedia((query) => query.includes('dark')) as unknown as typeof window.matchMedia;
  setPalette('slate');
  render(<Appearance />);

  const group = screen.getByRole('radiogroup', { name: 'Palette' });
  const cards = group.querySelectorAll('[role="radio"]');
  expect([...cards].map((c) => c.textContent?.match(/Graphite|Warm|Slate/)?.[0])).toEqual(['Graphite', 'Warm', 'Slate']);
  // The thumbnails are drawn in the scheme in force, each with its own palette's tokens.
  expect([...group.querySelectorAll('.theme-card-shot')].map((s) => s.getAttribute('data-palette'))).toEqual(['graphite', 'warm', 'slate']);
  expect(group.querySelector('[data-palette="graphite"]')?.getAttribute('data-theme')).toBe('dark');
  expect(cards[2].getAttribute('aria-checked')).toBe('true');

  fireEvent.click(cards[0]);
  expect(document.documentElement.dataset.palette).toBe('graphite');
  expect(cards[0].getAttribute('aria-checked')).toBe('true');
  expect(cards[2].getAttribute('aria-checked')).toBe('false');
});
