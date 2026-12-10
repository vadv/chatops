// §10.4: the keys a phone's keyboard cannot reach. What matters is what they send — a wrong escape
// sequence is worse than no button, because the shell reads it as text.

import { fireEvent, render, screen } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import { KeyRow, sequence } from './KeyRow';

const key = (name: string) => screen.getByRole('button', { name });

describe('the key row', () => {
  it('sends the sequences a shell reads as keys, not as text', () => {
    const onKey = vi.fn();
    render(<KeyRow onKey={onKey} />);
    fireEvent.click(key('Esc'));
    fireEvent.click(key('Tab'));
    fireEvent.click(key('↑'));
    fireEvent.click(key('|'));
    expect(onKey.mock.calls.map((c) => c[0])).toEqual(['\x1b', '\t', '\x1b[A', '|']);
  });

  it('sticks Ctrl to the next key and spends it', () => {
    const onKey = vi.fn();
    render(<KeyRow onKey={onKey} />);
    fireEvent.click(key('Ctrl'));
    expect(key('Ctrl').getAttribute('aria-pressed')).toBe('true');
    // An arrow has a control form: word-jump, which is what a finger wants Ctrl for.
    fireEvent.click(key('←'));
    expect(onKey.mock.calls.at(-1)?.[0]).toBe('\x1b[1;5D');
    // And it is spent: the next key is the plain one.
    fireEvent.click(key('←'));
    expect(onKey.mock.calls.at(-1)?.[0]).toBe('\x1b[D');
    expect(key('Ctrl').getAttribute('aria-pressed')).toBe('false');
  });

  it('drops a modifier a key cannot use, rather than sending it as text', () => {
    const onKey = vi.fn();
    render(<KeyRow onKey={onKey} />);
    fireEvent.click(key('Ctrl'));
    fireEvent.click(key('/'));
    // `\x1b/` would land in the shell as a literal escape character.
    expect(onKey.mock.calls.at(-1)?.[0]).toBe('/');
    expect(key('Ctrl').getAttribute('aria-pressed')).toBe('false');
  });

  it('prefixes Alt, and turns it off after one key', () => {
    const onKey = vi.fn();
    render(<KeyRow onKey={onKey} />);
    fireEvent.click(key('Alt'));
    fireEvent.click(key('-'));
    expect(onKey.mock.calls.at(-1)?.[0]).toBe('\x1b-');
    fireEvent.click(key('-'));
    expect(onKey.mock.calls.at(-1)?.[0]).toBe('-');
  });

  it('sends ^C on its own, without a modifier', () => {
    const onKey = vi.fn();
    render(<KeyRow onKey={onKey} />);
    fireEvent.click(key('Ctrl'));
    fireEvent.click(key('^C'));
    expect(onKey.mock.calls.at(-1)?.[0]).toBe('\x03');
    // And ^C spends the modifier even though it ignores it, so Ctrl is not still lit afterwards.
    expect(key('Ctrl').getAttribute('aria-pressed')).toBe('false');
  });
});

describe('the sequence a key takes', () => {
  const arrow = { label: '↑', seq: '\x1b[A', ctrl: '\x1b[1;5A' };

  it('is the control form when Ctrl is held and one exists', () => {
    expect(sequence(arrow, true, false)).toBe('\x1b[1;5A');
  });

  it('is the plain form otherwise, and Alt only prefixes', () => {
    expect(sequence(arrow, false, false)).toBe('\x1b[A');
    expect(sequence(arrow, false, true)).toBe('\x1b\x1b[A');
  });
});
