import { describe, expect, it } from 'vitest';
import { leavesUpward, rowsBox, stickAfter } from './follow';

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

describe('the element the scroll anchor walks', () => {
  const dom = (html: string) => {
    const host = document.createElement('div');
    host.innerHTML = html;
    return host.firstElementChild as Element;
  };

  it('walks the timeline, not the wrapper around it', () => {
    // The wrapper holds the minimap beside the rows, and the minimap's rect moves one-for-one
    // with the scroll: anchoring to it makes every correction undo the scroll, and the view
    // shakes. So the walk goes past the wrapper to the <ol>.
    const scroller = dom(
      `<div class="scroller"><div class="tl-wrap"><div class="minimap"></div><ol class="timeline"><li class="tl-row"></li></ol></div></div>`,
    );
    expect(rowsBox(scroller)?.className).toBe('timeline');
  });

  it('never hands back the minimap as the row to hold on to', () => {
    const scroller = dom(
      `<div class="scroller"><div class="tl-wrap"><div class="minimap"></div><ol class="timeline"><li class="tl-row"></li></ol></div></div>`,
    );
    const box = rowsBox(scroller);
    // The map is a sibling of the rows' parent, so it is not in the list the anchor picks from.
    expect(box?.contains(document.querySelector('.minimap'))).toBe(false);
  });

  it('falls back to the wrapper when there is no timeline yet', () => {
    // An empty or failed thread has rows nowhere: the wrapper is the only thing to walk.
    const scroller = dom(`<div class="scroller"><div class="thread-wait"></div></div>`);
    expect(rowsBox(scroller)?.className).toBe('thread-wait');
  });

  it('survives a scroller that is not there', () => {
    expect(rowsBox(null)).toBeNull();
  });
});
