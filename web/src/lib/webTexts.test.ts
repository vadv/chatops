// The interface is English: one language for one team, and text nobody can grep for is text nobody
// ever removes. This walks the sources and says where it found another alphabet.
//
// Typographic marks are welcome; what lands here by accident is a label in someone's alphabet,
// and it survives precisely because nobody can search for it. A test may hold any text it needs.
//
// Files come through vite's ?raw import, not node's fs: the typecheck has no @types/node.
import { expect, it } from 'vitest';

const SOURCES = import.meta.glob('../**/*.{ts,tsx,css}', { query: '?raw', import: 'default', eager: true }) as Record<string, string>;

const LETTER = /\p{L}/u;
const LATIN = /\p{Script=Latin}/u;

// The one exempt file holds the search synonyms of §9.4: Russian words that find an English label
// («добавка» must find "Addition to the prompt"). It is the opposite of what this test fears — the
// whole point of that table is that it can be grepped, in both alphabets, by whoever needs it.
// Nothing in it is rendered: the reader sees the English label and never the word they typed.
// Vite hands a file beside the test `./name.ts` and one above it `../name.ts`, so the pattern
// names the file and not the road to it.
const DATA = /searchWords\.ts$/;

/** Letters from another alphabet; punctuation, digits and symbols are not letters. */
function foreign(line: string): string {
  let out = '';
  for (const ch of line) if (LETTER.test(ch) && !LATIN.test(ch)) out += ch;
  return out;
}

it('the web sources are in English: no text in another alphabet', () => {
  const offenders: string[] = [];
  const checked = Object.entries(SOURCES).filter(([path]) => !/\.test\.tsx?$/.test(path) && !DATA.test(path));
  for (const [file, text] of checked) {
    text.split('\n').forEach((line, i) => {
      const found = foreign(line);
      if (found) offenders.push(`${file.replace(/^\.\.\//, '')}:${i + 1} [${found}]: ${line.trim().slice(0, 90)}`);
    });
  }
  // Reading nothing would pass forever, so the walk itself has to have found the sources, and the
  // exemption must still cover a file that exists — a stale pattern would exempt nothing forever.
  expect(checked.length).toBeGreaterThan(50);
  expect(
    Object.keys(SOURCES).some((p) => DATA.test(p)),
    'the exempt synonym table is gone',
  ).toBe(true);
  expect(offenders, `${offenders.length} line(s) in another alphabet:\n${offenders.join('\n')}`).toEqual([]);
});
