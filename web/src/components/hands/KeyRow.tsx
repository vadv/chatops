// The keys a phone's keyboard does not have (§10.4). Esc, Tab and the arrows are the ones a shell
// asks for constantly and an on-screen keyboard cannot reach; a finger cannot type Ctrl- either,
// so it sticks until the next key instead of being held.

import { useState } from 'react';
import { cx } from '../../lib/cx';

interface Key {
  label: string;
  /** What the shell sees. */
  seq: string;
  /** Its control form, when there is one. */
  ctrl?: string;
}

/** `seq` is what the shell sees. `ctrl` is its control form, when there is one. */
const KEYS: Key[] = [
  { label: 'Esc', seq: '\x1b' },
  { label: 'Tab', seq: '\t' },
  { label: '↑', seq: '\x1b[A', ctrl: '\x1b[1;5A' },
  { label: '↓', seq: '\x1b[B', ctrl: '\x1b[1;5B' },
  { label: '←', seq: '\x1b[D', ctrl: '\x1b[1;5D' },
  { label: '→', seq: '\x1b[C', ctrl: '\x1b[1;5C' },
  { label: '|', seq: '|' },
  { label: '/', seq: '/' },
  { label: '~', seq: '~' },
  { label: '-', seq: '-' },
];

/**
 * What the key sends, given the modifiers held. A key with no control form takes the plain one —
 * `Alt` still prefixes, because that is what a terminal does with it.
 */
export function sequence(key: Key, ctrl: boolean, alt: boolean): string {
  const seq = ctrl && key.ctrl ? key.ctrl : key.seq;
  return alt ? `\x1b${seq}` : seq;
}

export function KeyRow({ onKey }: { onKey: (seq: string) => void }) {
  const [held, setHeld] = useState({ ctrl: false, alt: false });

  const press = (seq: string) => {
    onKey(seq);
    // One key, one modifier: holding Ctrl across two keys is not a thing a shell does. It is
    // spent here and nowhere else, so a key that ignores its modifier still spends it — otherwise
    // Ctrl would still be lit after ^C and land on whatever came next.
    setHeld({ ctrl: false, alt: false });
  };

  const mod = (name: 'ctrl' | 'alt') => (
    <button
      key={name}
      type="button"
      className={cx('key', held[name] && 'on')}
      aria-pressed={held[name]}
      onClick={() => setHeld((h) => ({ ...h, [name]: !h[name] }))}
    >
      {name === 'ctrl' ? 'Ctrl' : 'Alt'}
    </button>
  );

  return (
    <div className="keyrow" role="group" aria-label="Shell keys">
      {mod('ctrl')}
      {mod('alt')}
      {KEYS.map((key) => (
        <button key={key.label} type="button" className="key" onClick={() => press(sequence(key, held.ctrl, held.alt))}>
          {key.label}
        </button>
      ))}
      {/* Apart and red: it is the one key here that ends something. */}
      <button type="button" className="key brk" onClick={() => press('\x03')}>
        ^C
      </button>
    </div>
  );
}
