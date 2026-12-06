// Every palette in tokens.css has to stay readable. The ratios are checked here rather
// than trusted, because a palette is easy to tune by eye and easy to break by one step:
// muted text that falls under 4.5 : 1 was a real bug on the light theme once.

import { describe, expect, it } from 'vitest';
import css from './tokens.css?raw';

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
