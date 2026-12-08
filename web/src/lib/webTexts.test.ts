// The interface is English: one language for one team, and text nobody can grep for is text nobody
// ever removes. This walks the sources and says where it found another alphabet.
//
// Typographic marks are welcome - the interface writes . - > and the key glyphs. What lands here by
// accident is a label typed in the alphabet someone thinks in, and it survives precisely because no
// one can search for it.
//
// Tests are their own business: a test may hold any text it needs to prove a point, including sample
// messages in the language of the problem they are about.

import { existsSync, readdirSync, readFileSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { expect, it } from 'vitest';

/** vitest runs from the web package; pointing it at the sources from a different cwd still works. */
function webSrc(): string {
  let dir = process.cwd();
  for (let up = 0; up < 5; up++, dir = join(dir, '..')) {
    for (const candidate of [join(dir, 'src'), join(dir, 'web', 'src')]) {
      if (existsSync(join(candidate, 'lib/webTexts.test.ts'))) return candidate;
    }
  }
  throw new Error(`web/src not found from ${process.cwd()}`);
}

const SRC = webSrc();

function sources(dir: string, found: string[] = []): string[] {
  for (const entry of readdirSync(dir)) {
    const path = join(dir, entry);
    if (statSync(path).isDirectory()) sources(path, found);
    else if (/\.(?:ts|tsx|css)$/.test(entry) && !/\.test\.tsx?$/.test(entry)) found.push(path);
  }
  return found;
}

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
  for (const path of sources(SRC)) {
    readFileSync(path, 'utf8')
      .split('\n')
      .forEach((line, i) => {
        const found = foreign(line);
        if (found) offenders.push(`${path.slice(SRC.length)}:${i + 1} [${found}]: ${line.trim().slice(0, 90)}`);
      });
  }
  expect(offenders, `${offenders.length} line(s) in another alphabet:\n${offenders.join('\n')}`).toEqual([]);
});
