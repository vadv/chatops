import { expect, it } from 'vitest';
import { leavesUpward, stickAfter } from './follow';

it('follows again when the reader comes back down to the bottom', () => {
  expect(stickAfter(false, true, true, false)).toBe(true);
});

it('lets go on any move of the reader that is not that', () => {
  // Far from the bottom, going either way.
  expect(stickAfter(true, false, true, false)).toBe(false);
  expect(stickAfter(true, false, false, false)).toBe(false);
  // Seen live: within 80 px of the bottom, every step up was pulled back.
  expect(stickAfter(true, true, false, false)).toBe(false);
});

it('hears nothing of the reader in a scroll the page made itself', () => {
  expect(stickAfter(true, true, false, true)).toBe(true);
  expect(stickAfter(false, false, true, true)).toBe(false);
});

it('knows the keys that take the reader up', () => {
  expect(leavesUpward('ArrowUp')).toBe(true);
  expect(leavesUpward('PageUp')).toBe(true);
  expect(leavesUpward('Home')).toBe(true);
  expect(leavesUpward('ArrowDown')).toBe(false);
  expect(leavesUpward('End')).toBe(false);
  expect(leavesUpward('a')).toBe(false);
});
