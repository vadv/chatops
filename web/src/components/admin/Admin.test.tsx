// §9.3: the administration sections are a submenu on the left of the page, in two groups, and the
// second group says out loud that it is this browser.

import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

vi.mock('../../lib/router', () => ({ navigate: vi.fn() }));

import { store } from '../../lib/store';
import type { Provider } from '../../lib/types';
import { Admin } from './Admin';

afterEach(() => {
  cleanup();
});

describe('the administration page', () => {
  it('groups the sections by what they touch', () => {
    render(<Admin tab="model" />);
    const groups = [...document.querySelectorAll('.admin-group')].map((g) => ({
      name: g.querySelector('.admin-group-name')?.textContent,
      items: [...g.querySelectorAll('.admin-item')].map((i) => i.textContent),
    }));
    expect(groups.map((g) => g.name)).toEqual(['Service', 'This device']);
    expect(groups[0].items).toEqual(['Models', 'Prompts', 'Keys', 'Secrets', 'Storage']);
    expect(groups[1].items).toEqual(['Notifications', 'Appearance']);
  });

  it('gives Notifications its own section instead of nesting it in Appearance', () => {
    // It used to be a block inside Appearance; §9.3 makes it a section of its own.
    render(<Admin tab="notifications" />);
    // Marked as the current page, and the section it opens is the one about notifications.
    expect(screen.getByRole('button', { name: 'Notifications' })?.getAttribute('aria-current')).toBe('page');
    expect(screen.getByRole('button', { name: /Notifications/ }).textContent).toContain('Notifications');
  });

  it('falls back to the first section when the address names none', () => {
    render(<Admin tab="no-such-section" />);
    expect(screen.getByRole('button', { name: 'Prompts' })?.getAttribute('aria-current')).toBe('page');
  });
});

describe('a provider is a row until it is opened', () => {
  // Every field of `Provider`, because the row reads all of them.
  const provider = (over: Partial<Provider>): Provider =>
    ({
      max_output_tokens: 8192,
      temperature: 0.7,
      extra_body: {},
      images: false,
      mock: false,
      ...over,
      // The rest is optional in the literal above and required on `Provider`.
    }) as Provider;

  const seeded = () => {
    store.state.ready = true;
    store.state.providers = {
      default: 'glm',
      providers: [
        provider({
          name: 'glm',
          base_url: 'https://open.bigmodel.cn/api/paas/v4',
          model: 'glm-5.3',
          context_window: 204_800,
          key_hint: '…3348',
        }),
        provider({ name: 'local', base_url: 'http://localhost:8000/v1', model: 'qwen3', context_window: 32_768, key_hint: null }),
      ],
    };
  };

  beforeEach(() => {
    store.state = { ...store.state, ready: false, providers: null };
    seeded();
  });

  it('shows seven read-only cells per provider, with the key as its last four', async () => {
    const { Model } = await import('./Model');
    render(<Model />);
    await vi.waitFor(() => expect(document.querySelectorAll('.provider-sum-btn').length).toBe(2));
    // §9.3: `★ · имя · URL · модель · контекст · ключ …3348 · здоровье`.
    expect(document.querySelectorAll('.provider-sum-cell').length).toBe(8); // four per row
    expect([...document.querySelectorAll('.provider-sum-btn')][0].textContent).toContain('…3348');
    // No saved key is a dash, not a blank — a blank cell reads as "not checked".
    expect([...document.querySelectorAll('.provider-sum-btn')][1].textContent).toContain('—');
  });

  it('keeps the form shut until the row is opened', async () => {
    const { Model } = await import('./Model');
    render(<Model />);
    await vi.waitFor(() => expect(document.querySelector('.provider-sum-btn')).not.toBeNull());
    expect(document.querySelector('.provider-row-main')).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: /glm/ }));
    expect(document.querySelector('.provider-row-main')).not.toBeNull();
    expect(document.querySelector('.provider-sum-btn')?.getAttribute('aria-expanded')).toBe('true');
  });
});
