// Following a stream of text with the view: stay at the bottom while the reader is
// there, let go the moment the reader leaves, come back when they do.
//
// Intent is read from the reader's input — a wheel tick, a key, a hand on the scrollbar — never
// from how far they got: a fast stream re-sticks the view between trackpad steps.

/** Whether the view follows the stream after a scroll event. A scroll the page made
 * itself says nothing of the reader, and changes nothing. The reader's own: they follow
 * again only by coming back down near the bottom — a move up, however small, is leaving. */
export function stickAfter(_current: boolean, near: boolean, down: boolean, programmatic: boolean): boolean {
  if (programmatic) return _current;
  return near && down;
}

/** A key that moves the view up, and so means the reader is leaving. */
export function leavesUpward(key: string): boolean {
  return key === 'ArrowUp' || key === 'PageUp' || key === 'Home';
}

/**
 * The element whose children are the timeline's rows.
 *
 * The scroller holds a wrapper, because the minimap has to be positioned against the content and
 * not against the viewport — and walking that wrapper's children anchors to the map, whose rect
 * moves one-for-one with the scroll. The correction then undoes the scroll, the scroll moves the
 * map, and the view shakes. So the walk goes to the `<ol>`; when there is no timeline yet (an
 * empty thread, a failed one) the wrapper is the only thing there.
 */
export function rowsBox(scroller: Element | null): Element | null {
  return scroller?.querySelector('.timeline') ?? scroller?.firstElementChild ?? null;
}
