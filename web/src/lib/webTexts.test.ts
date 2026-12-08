// The interface is English: one language for one team, and text nobody can grep for is text nobody
// ever removes. This walks the sources and says where it found another alphabet.
//
// Typographic marks are welcome - the interface writes - . > and the key glyphs. What lands here by
// accident is a label typed in the alphabet someone thinks in, and it survives precisely because no
// one can search for it.
//
// Tests are their own business: a test may hold any text it needs to prove a point, including sample
// messages in the language of the problem they are about.
//
// The files come through vite's ?raw import rather than node's fs: this project's typecheck has no
// @types/node, and the production build typechecks every file in src - including this one.

import { expect, it } from 'vitest';

const SOURCES = import.meta.glob('../**/*.{ts,tsx,css}', { query: '?raw', import: 'default', eager: true }) as Record<string, string>;

const LETTER = /\p{L}/u;
const LATIN = /\p{Script=Latin}/u;

/** Letters from another alphabet; punctuation, digits and symbols are not letters. */
function foreign(line: string): string {
  let out = '';
  for (const ch of line) if (LETTER.test(ch) && !LATIN.test(ch)) out += ch;
  return out;
}

it('the web sources are in English: no text in another alphabet', () => {
  const offenders: string[] = [];
  const checked = Object.entries(SOURCES).filter(([path]) => !/\.test\.tsx?$/.test(path));
  for (const [file, text] of checked) {
    text.split('\n').forEach((line, i) => {
      const found = foreign(line);
      if (found) offenders.push(`${file.replace(/^\.\.\//, '')}:${i + 1} [${found}]: ${line.trim().slice(0, 90)}`);
    });
  }
  // Reading nothing would pass forever, so the walk itself has to have found the sources.
  expect(checked.length).toBeGreaterThan(50);
  expect(offenders, `${offenders.length} line(s) in another alphabet:\n${offenders.join('\n')}`).toEqual([]);
});
