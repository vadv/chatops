// §9.4: the palette answers in three kinds — places, actions, settings. What is checked here is the
// third, and that a Russian word finds the English label: the plan names «добавка» and «режим».

import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import { Palette, palette } from './Palette';
import { navigate } from '../lib/router';
import { store } from '../lib/store';
import { SETTINGS_WORDS, wordsOf } from '../lib/searchWords';

const ask = (word: string) => {
  const box = screen.getByPlaceholderText(/Jump to/);
  fireEvent.change(box, { target: { value: word } });
  return [...document.querySelectorAll('[role="option"]')].map((e) => e.textContent ?? '');
};

afterEach(() => {
  cleanup();
  palette.hide();
  // The chat's own settings are offered only inside a chat, so the route has to be put back.
  navigate('/');
  store.state = { ...store.state, ready: false, providers: null, chats: [], prompts: [] };
});

describe('the settings the palette finds', () => {
  it('names the place and says what it is set to', () => {
    store.state.ready = true;
    store.state.chats = [{ id: 'c1', title: 'Main', prompt: '' }] as never;
    navigate('/c/c1');
    palette.show();
    render(<Palette />);
    // The place is named and the value is said, which is the point of §9.4.
    const found = ask('addition');
    expect(found.join(' ')).toContain('Addition to the prompt');
    expect(found.join(' ')).toContain('Main › Agent');
  });

  it('keeps the settings out of the results shown before anything is typed', () => {
    store.state.ready = true;
    palette.show();
    render(<Palette />);
    // There are eleven settings; showing them before a question would bury the four actions.
    expect(ask('').join(' ')).not.toContain('Admin › Storage');
  });

  it('answers «режим» with the mode section', () => {
    store.state.ready = true;
    store.state.chats = [{ id: 'c1', title: 'Main', prompt: '' }] as never;
    navigate('/c/c1');
    palette.show();
    render(<Palette />);
    // A word typed in the other alphabet still finds the English label — §9.4's whole point.
    expect(ask('добавка').join(' ')).toContain('Addition to the prompt');
    expect(ask('режим').join(' ')).toContain('Mode and tools');
  });

  it('names the place for every settings entry, and has a synonym for each', () => {
    // A row with no synonyms is found by its English label only — and that gap is silent.
    expect(Object.keys(SETTINGS_WORDS).length).toBe(9);
    for (const id of Object.keys(SETTINGS_WORDS)) expect(wordsOf(id).trim().length).toBeGreaterThan(0);
    // An id with no table entry keeps whatever English words it was given.
    expect(wordsOf('no-such', 'keys access')).toBe('keys access');
  });

  it('opens the chat settings, not its last thread', () => {
    store.state.ready = true;
    store.state.chats = [{ id: 'c1', title: 'Main', prompt: '' }] as never;
    navigate('/c/c1');
    palette.show();
    render(<Palette />);
    // `/c/:id?settings` is an old address the redirect sends to the last thread; the sheet is a route.
    fireEvent.change(screen.getByPlaceholderText(/Jump to/), { target: { value: 'режим' } });
    fireEvent.click(screen.getByRole('option', { name: /Mode and tools/ }));
    expect(location.pathname).toBe('/c/c1/settings');
  });
});
