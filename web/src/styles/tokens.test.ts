// Every palette in tokens.css has to stay readable. The ratios are checked here rather
// than trusted, because a palette is easy to tune by eye and easy to break by one step:
// muted text that falls under 4.5 : 1 was a real bug on the light theme once.

import { describe, expect, it } from 'vitest';
import css from './tokens.css?raw';

import base from './base.css?raw';
import composer from './thread-composer.css?raw';
import content from './content.css?raw';
import context from './thread-context.css?raw';
import controls from './controls.css?raw';
import hands from './hands.css?raw';
import injections from './injections.css?raw';
import pages from './pages.css?raw';
import shell from './shell.css?raw';
import steps from './thread-steps.css?raw';
import thread from './thread.css?raw';
import timeline from './thread-timeline.css?raw';

const STYLES: ReadonlyArray<[string, string]> = [
  ['base', base],
  ['composer', composer],
  ['content', content],
  ['context', context],
  ['controls', controls],
  ['hands', hands],
  ['injections', injections],
  ['pages', pages],
  ['shell', shell],
  ['steps', steps],
  ['thread', thread],
  ['timeline', timeline],
];

type Color = { r: number; g: number; b: number; a: number };

/** `#rgb`, `#rrggbb` or `rgb(r g b / a)`. */
function parse(value: string): Color {
  const hex = /^#([0-9a-f]{3}|[0-9a-f]{6})$/i.exec(value.trim());
  if (hex) {
    const h = hex[1].length === 3 ? [...hex[1]].map((c) => c + c).join('') : hex[1];
    const n = parseInt(h, 16);
    return { r: (n >> 16) & 255, g: (n >> 8) & 255, b: n & 255, a: 1 };
  }
  const rgb = /^rgb\((\d+) (\d+) (\d+)(?:\s*\/\s*([\d.]+))?\)$/.exec(value.trim().replace(/\s+/g, ' '));
  if (rgb) return { r: +rgb[1], g: +rgb[2], b: +rgb[3], a: rgb[4] === undefined ? 1 : +rgb[4] };
  throw new Error(`not a color: ${value}`);
}

const luminance = ({ r, g, b }: Color) => {
  const f = (c: number) => {
    const s = c / 255;
    return s <= 0.03928 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
  };
  return 0.2126 * f(r) + 0.7152 * f(g) + 0.0722 * f(b);
};

/** WCAG 2.x contrast ratio of two opaque colors. */
function ratio(a: string, b: string): number {
  const [x, y] = [luminance(parse(a)), luminance(parse(b))];
  return (Math.max(x, y) + 0.05) / (Math.min(x, y) + 0.05);
}

/** Tokens of every `[data-theme='x'][data-palette='y']` block, keyed `x/y`. */
function palettes(): Record<string, Record<string, string>> {
  const out: Record<string, Record<string, string>> = {};
  const block = /\[data-theme='(dark|light)'\]\[data-palette='([a-z]+)'\][^{]*\{([^}]*)\}/g;
  for (const m of css.matchAll(block)) {
    const tokens: Record<string, string> = {};
    for (const d of m[3].matchAll(/--([a-z0-9-]+):\s*([^;]+);/g)) tokens[d[1]] = d[2];
    out[`${m[1]}/${m[2]}`] = tokens;
  }
  return out;
}

const THEMES = ['dark/graphite', 'dark/warm', 'dark/slate', 'light/graphite', 'light/warm', 'light/slate'];

/** Text on the page and on a card. Surfaces differ by a hair, so the card is checked too. */
function textOn(t: Record<string, string>, ink: string, floor: number) {
  for (const surface of ['bg-0', 'bg-2']) {
    const r = ratio(t[ink], t[surface]);
    expect(r, `${ink} on ${surface} is ${r.toFixed(2)} : 1`).toBeGreaterThanOrEqual(floor);
  }
}

describe('the palettes', () => {
  it('are all present', () => {
    const found = Object.keys(palettes());
    expect(found.sort()).toEqual([...THEMES].sort());
  });

  for (const id of THEMES) {
    describe(id, () => {
      const t = palettes()[id];

      it('keeps body text at AAA and secondary text at AA or better', () => {
        textOn(t, 'fg-0', 7);
        textOn(t, 'fg-1', 7);
        textOn(t, 'fg-2', 4.5);
        textOn(t, 'fg-3', 4.5);
      });

      it('keeps the faint tier legible', () => {
        textOn(t, 'fg-4', 3);
      });

      it('keeps every signal readable as text', () => {
        for (const signal of ['acc', 'mint', 'violet', 'amber', 'red', 'blue']) textOn(t, signal, 4.5);
      });

      it('keeps the ink on the filled buttons readable', () => {
        for (const [fill, ink] of [
          ['acc', 'acc-ink'],
          ['acc-strong', 'acc-ink'],
          ['mint', 'mint-ink'],
          ['red', 'red-ink'],
        ]) {
          const r = ratio(t[fill], t[ink]);
          expect(r, `${ink} on ${fill} is ${r.toFixed(2)} : 1`).toBeGreaterThanOrEqual(4.5);
        }
      });

      it('gives a hairline a chance to be seen', () => {
        for (const line of ['line-2', 'line-3']) {
          const r = ratio(t[line], t['bg-2']);
          expect(r, `${line} on bg-2 is ${r.toFixed(2)} : 1`).toBeGreaterThanOrEqual(1.12);
        }
      });
    });
  }
});

// One scale, seven steps (ui-redesign §13). Eighteen sizes were the complaint: a screen
// ended up with a dozen weights and no hierarchy, and every new component picked its own.
describe('the type scale', () => {
  it('defines exactly seven sizes', () => {
    const sizes = [...css.matchAll(/(--fs-\d+):\s*([^;]+);/g)].map((m) => `${m[1]}=${m[2].trim()}`);
    expect(sizes).toEqual(['--fs-1=11px', '--fs-2=12px', '--fs-3=13px', '--fs-4=15px', '--fs-5=16px', '--fs-6=20px', '--fs-7=28px']);
  });

  for (const [name, text] of STYLES) {
    it(`${name}.css sets font-size only from the scale`, () => {
      const off = [...text.matchAll(/font-size:\s*([^;]+);/g)]
        .map((m) => m[1].trim())
        .filter((v) => v !== 'inherit' && !/^var\(--fs-\d\)$/.test(v));
      expect(off, `raw font-size in ${name}.css: ${off.join(', ')}`).toEqual([]);
    });
  }
});

// One 4px grid for spacing (§13), with 2 as the hairline exception, and four radii.
describe('the spacing and shape scales', () => {
  const SPACE = /^(?:var\(--sp-[0-7]\)|0|auto)$/;
  const SHAPE = /^(?:var\(--r-(?:6|8|10|16)\)|var\(--pill\)|50%|inherit)$/;

  it('defines the grid and the four radii', () => {
    const sp = [...css.matchAll(/(--sp-\d+):\s*([^;]+);/g)].map((m) => `${m[1]}=${m[2].trim()}`);
    expect(sp).toEqual([
      '--sp-0=2px',
      '--sp-1=4px',
      '--sp-2=8px',
      '--sp-3=12px',
      '--sp-4=16px',
      '--sp-5=24px',
      '--sp-6=32px',
      '--sp-7=48px',
    ]);
    expect([...css.matchAll(/(--r-\d+):\s*([^;]+);/g)].map((m) => `${m[1]}=${m[2].trim()}`)).toEqual([
      '--r-6=6px',
      '--r-8=8px',
      '--r-10=10px',
      '--r-16=16px',
    ]);
  });

  for (const [name, text] of STYLES) {
    it(`${name}.css spaces from the grid`, () => {
      const off = [...text.matchAll(/^\s*((?:padding|margin)(?:-[a-z]+)?|(?:row-|column-)?gap)\s*:\s*([^;]+);/gm)]
        .flatMap((m) => m[2].trim().split(/\s+/))
        .filter((v) => v.endsWith('px') && +v.slice(0, -2) > 2 && !SPACE.test(v));
      expect(off, `off-grid spacing in ${name}.css: ${off.join(', ')}`).toEqual([]);
    });

    it(`${name}.css rounds from the four radii`, () => {
      const off = [...text.matchAll(/^\s*border-radius\s*:\s*([^;]+);/gm)]
        .flatMap((m) => m[1].trim().split(/\s+/))
        .filter((v) => v !== '0' && !SHAPE.test(v) && !/^\dpx$/.test(v));
      expect(off, `off-scale radius in ${name}.css: ${off.join(', ')}`).toEqual([]);
    });
  }
});

describe('the responsive axes', () => {
  // §12: three widths, and the other two axes are the pointer and the height. Five breakpoints
  // each with their own logic is what the plan removes — a rule written against 860 knows nothing
  // about 700, and the two drift apart the first time one of them is edited.
  const WIDTHS = new Set(['700', '1100']);

  it('breaks the layout at compact and expanded, and nowhere else', () => {
    const used = new Map<string, string[]>();
    for (const [name, text] of STYLES) {
      for (const m of text.matchAll(/@media[^{]*max-width:\s*(\d+)px/g)) {
        used.set(m[1], [...(used.get(m[1]) ?? []), name]);
      }
    }
    const off = [...used.keys()].filter((w) => !WIDTHS.has(w));
    expect(off.map((w) => `${w}px in ${(used.get(w) ?? []).join(', ')}`)).toEqual([]);
  });

  it('has both of them, or one of the two is dead code', () => {
    const all = STYLES.map(([, text]) => text).join('\n');
    for (const w of WIDTHS) expect(all).toContain(`max-width: ${w}px`);
  });

  it('takes the height axis and the pointer axis, not a width for either', () => {
    const all = STYLES.map(([, text]) => text).join('\n');
    expect(all).toContain('max-height: 519px');
    expect(all).toContain('pointer: coarse');
  });
});

describe('targets a finger can hit', () => {
  // §12: 44px, reached by extending the hit area rather than growing the box, so a dense row
  // stays dense. The arithmetic is the part that can be wrong — a family at 32px needs 6px a side,
  // and a rule written with 4px would quietly leave it at 40.
  const TARGET = 44;

  it('extends every family it names, and positions each one first', () => {
    const root = STYLES.find(([name]) => name === 'base')![1];
    const block = root.slice(root.indexOf('@media (pointer: coarse)'));
    // One selector per line, the way the stylesheets are written — `.segmented > button` is one
    // selector and no class-name regex reads it.
    const lines = block.split('\n').map((l) => l.trim());
    const extended = lines.filter((l) => l.endsWith('::after,')).map((l) => l.slice(0, -'::after,'.length));
    const relative = new Set(lines.filter((l) => l.endsWith(',')).map((l) => l.slice(0, -1)));

    expect(extended.length, 'families with a hit area').toBeGreaterThanOrEqual(6);
    // An ::after is measured against the nearest positioned ancestor. Without `position: relative`
    // on the control it would be measured against the row instead, and the hit area would land
    // nowhere near the thing it is meant to widen.
    expect(extended.filter((sel) => !relative.has(sel))).toEqual([]);
  });

  it('reaches 44 from the tallest box it is applied to', () => {
    const tokens = Object.fromEntries([...css.matchAll(/(--h-[a-z-]+):\s*(\d+)px/g)].map((m) => [m[1], +m[2]]));
    const grow = 8 * 2;
    // `--h-row` 28 is the smallest of the heights and the one the extension is sized against:
    // 28 + 16 = 44 exactly. Anything taller only gains margin.
    expect(tokens['--h-row'] + grow).toBe(TARGET);
    expect(tokens['--h-control'] + grow).toBeGreaterThanOrEqual(TARGET);
  });

  it('gives a field 16px, which is where iOS stops zooming in', () => {
    const root = STYLES.find(([name]) => name === 'base')![1];
    const block = root.slice(root.indexOf('@media (pointer: coarse)'));
    expect(block).toMatch(/input,\s*\n?\s*textarea,\s*\n?\s*select\s*\{\s*font-size: var\(--fs-5\)/);
    expect(css).toMatch(/--fs-5:\s*16px/);
  });
});

describe('the height axis gives up its room', () => {
  // §11: the on-screen keyboard in landscape leaves about 420px. What is left has to be the
  // thing being read, so the bar whose only job is to say where to go goes with it.
  it('hides the bottom bar while the keyboard is up', () => {
    const line = STYLES.find(([name]) => name === 'thread')![1];
    const block = line.slice(line.indexOf('@media (max-height: 519px)'));
    expect(block).toMatch(/\.tabbar\s*\{\s*display: none;/);
    // And the row the bar was given is taken back, or the page keeps a 56px hole under itself.
    expect(block).toMatch(/\.app\s*\{\s*grid-template-rows: minmax\(0, 1fr\);/);
  });

  it('gives an iPad portrait drawer the width §11 names', () => {
    const drawer = STYLES.find(([name]) => name === 'shell')![1];
    expect(drawer).toMatch(/\.sidebar[^{]*\{[^}]*width: min\(86vw, 320px\)/);
  });
});

// The conversation column is the width the window gives it (§8). A 1000px cap on the column
// and a 74ch measure on the prose left the timeline, the composer and the message stranded in
// the middle of a wide screen — the whitespace complaint that shipped. Only the user's bubble
// keeps its own shape: it hugs its words, and never grows past the column.
describe('the conversation column fills the width it is given', () => {
  it('caps the column at nothing and holds no prose measure', () => {
    expect(css).toContain('--content: 100%;');
    expect(css).not.toContain('--measure');
    const all = STYLES.map(([, text]) => text).join('\n');
    expect(all).not.toContain('var(--measure)');
    expect(all).not.toMatch(/max-width:\s*1000px/);
  });

  it('keeps the user bubble hugging its words, within the column', () => {
    const block = /(?:^|\n)\s*\.user-msg\s*\{([^}]*)\}/.exec(timeline)![1];
    expect(block).toContain('width: fit-content');
    expect(block).toContain('max-width: 100%');
  });
});
