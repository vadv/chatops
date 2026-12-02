// One tooltip layer for everything marked with `data-tip`: rendered in a fixed
// layer so no overflow box clips it, flipping above the control when the window's
// bottom is near, and replacing the native title popup — one look everywhere.

import { useEffect, useLayoutEffect, useRef, useState } from 'react';

const DELAY = 350;

type Anchor = { text: string; x: number; below: number; above: number };
type Placed = { left: number; top: number; side: 'up' | 'down' };

/** Mount once, near the root. */
export function Tooltips() {
  const [anchor, setAnchor] = useState<Anchor | null>(null);
  const [placed, setPlaced] = useState<Placed | null>(null);
  const shown = useRef<HTMLElement | null>(null);
  const tip = useRef<HTMLDivElement>(null);
  const timer = useRef<number | undefined>(undefined);

  // The tooltip flips up when it would run past the window's bottom, and stays
  // inside the window sideways however long the text is.
  useLayoutEffect(() => {
    const el = tip.current;
    if (!anchor || !el) return;
    const r = el.getBoundingClientRect();
    const side = anchor.below + r.height + 8 <= window.innerHeight ? 'down' : 'up';
    const half = r.width / 2;
    const left = Math.min(Math.max(anchor.x, half + 8), window.innerWidth - half - 8);
    setPlaced({ left, top: side === 'down' ? anchor.below : anchor.above, side });
  }, [anchor]);

  useEffect(() => {
    const at = (target: EventTarget | null) => (target instanceof Element ? target.closest<HTMLElement>('[data-tip]') : null);

    const hide = () => {
      clearTimeout(timer.current);
      shown.current = null;
      setAnchor(null);
      setPlaced(null);
    };

    const over = (e: Event) => {
      const el = at(e.target);
      if (el === shown.current) return;
      hide();
      if (!el) return;
      // Its own open popover says everything a tooltip could: focus arrived by a click.
      if (el.getAttribute('aria-expanded') === 'true') return;
      if (el.closest('[role="tooltip"]')) return;
      shown.current = el;
      timer.current = window.setTimeout(() => {
        // The control may have gone away while the timer was running.
        if (!el.isConnected) return hide();
        const r = el.getBoundingClientRect();
        setAnchor({ text: el.dataset.tip ?? '', x: r.left + r.width / 2, below: r.bottom + 8, above: r.top - 8 });
      }, DELAY);
    };

    // Pointerout with a related target still inside the same control is not a leave.
    const out = (e: Event) => {
      if (at((e as PointerEvent).relatedTarget) === shown.current) return;
      hide();
    };

    document.addEventListener('pointerover', over);
    document.addEventListener('pointerout', out);
    document.addEventListener('focusin', over);
    document.addEventListener('focusout', hide);
    document.addEventListener('pointerdown', hide);
    window.addEventListener('scroll', hide, true);
    window.addEventListener('resize', hide);
    return () => {
      clearTimeout(timer.current);
      document.removeEventListener('pointerover', over);
      document.removeEventListener('pointerout', out);
      document.removeEventListener('focusin', over);
      document.removeEventListener('focusout', hide);
      document.removeEventListener('pointerdown', hide);
      window.removeEventListener('scroll', hide, true);
      window.removeEventListener('resize', hide);
    };
  }, []);

  if (!anchor) return null;
  return (
    <div
      ref={tip}
      className="tip"
      role="tooltip"
      data-side={placed?.side ?? 'down'}
      style={{ left: placed?.left ?? anchor.x, top: placed?.top ?? anchor.below, visibility: placed ? undefined : 'hidden' }}
    >
      {anchor.text}
    </div>
  );
}
