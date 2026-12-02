// Following a stream of text with the view: stay at the bottom while the reader is
// there, let go the moment the reader leaves, come back when they do.
//
// The rule that matters: the reader's intent is read from their input — a wheel tick, a
// finger, a key, a hand on the scrollbar — never from how far they got. A trackpad moves
// the view in steps of a few dozen pixels, and a fast stream re-sticks it between them:
// measured, fourteen moves up by 36 px, fourteen times pulled back within 110 ms.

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
