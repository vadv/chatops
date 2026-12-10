// The width axes of §12, as React sees them; the height and the pointer axes live in the stylesheet
// alone. Anything that has to branch in code reads the same words, or the two drift apart — which
// is exactly how `narrow()` came to disagree with the rail's own breakpoint.

import { useEffect, useState } from 'react';

/** The axis names from the plan. `compact` is a phone or a narrow split. */
export const AXIS = {
  compact: '(max-width: 700px)',
  /** Where the rail is pinned beside the page rather than sliding over it. */
  wide: '(min-width: 1100px)',
} as const;

export type Axis = keyof typeof AXIS;

/** True while the query matches, and re-reads when it stops matching. */
export function useAxis(axis: Axis): boolean {
  const [on, setOn] = useState(() => matches(axis));
  useEffect(() => {
    const mq = window.matchMedia(AXIS[axis]);
    const sync = () => setOn(mq.matches);
    sync();
    mq.addEventListener('change', sync);
    return () => mq.removeEventListener('change', sync);
  }, [axis]);
  return on;
}

export function matches(axis: Axis): boolean {
  return window.matchMedia(AXIS[axis]).matches;
}
