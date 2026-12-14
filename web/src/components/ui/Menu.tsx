// A dropdown menu: a trigger and a panel that follows it. The panel is placed in
// window coordinates, so no scroll box clips it, and it turns upward when it would
// run past the bottom of the window.

import { Ellipsis } from 'lucide-react';
import { useAxis } from '../../lib/axes';
import { cx } from '../../lib/cx';
import { useCallback, useEffect, useLayoutEffect, useRef, useState, type ReactNode } from 'react';
import { createPortal } from 'react-dom';

export function Menu({
  label,
  children,
  align = 'right',
  icon,
  summary,
  keepOpen,
  panelClassName,
  onOpen,
  drop = 'down',
}: {
  label: string;
  children: ReactNode;
  align?: 'left' | 'right';
  icon?: ReactNode;
  /** The trigger, when it is more than an icon. */
  summary?: ReactNode;
  /** Keep the panel open across clicks inside it (a small editor, not a list of commands). */
  keepOpen?: boolean;
  panelClassName?: string;
  /** Open upwards when the trigger sits at the bottom of the page. A menu that would
   * run past the bottom of the window turns up by itself, whatever this says. */
  drop?: 'down' | 'up';
  /** Called whenever the menu opens — by a click, by the keyboard, by code. */
  onOpen?: () => void;
}) {
  const [open, setOpen] = useState(false);
  // A menu inside a native modal portals into that dialog: the top layer paints over anything
  // left in the document body, so a panel portaled there would hide behind the modal.
  const [portal, setPortal] = useState<HTMLElement>(document.body);
  const [placed, setPlaced] = useState(false);
  const [style, setStyle] = useState<{ left: number; top: number; up: boolean }>({ left: 0, top: 0, up: false });
  const trigger = useRef<HTMLButtonElement>(null);
  const panel = useRef<HTMLDivElement>(null);
  const sheetRef = useRef<HTMLDivElement>(null);
  // §10.3: on a phone a menu is a sheet from the bottom, not a panel placed against a trigger.
  // The items land under the thumb instead of wherever the trigger happened to be.
  const sheet = useAxis('compact');

  const close = useCallback(() => {
    setOpen(false);
    setPlaced(false);
  }, []);

  // Place the panel against the trigger, flipping up when the window bottom is near.
  const place = useCallback(() => {
    const t = trigger.current;
    const p = panel.current;
    if (!t || !p) return;
    const tb = t.getBoundingClientRect();
    const pb = p.getBoundingClientRect();
    const edge = 8;
    const gap = 6;
    // The height the content wants, whatever cap was set last time.
    const natural = p.scrollHeight + (p.offsetHeight - p.clientHeight);
    const roomUp = tb.top - gap - edge;
    const roomDown = window.innerHeight - edge - tb.bottom - gap;
    const fitsUp = roomUp >= natural;
    const fitsDown = roomDown >= natural;
    // Either way it takes the side with more room when only one fits; a menu told to drop up
    // stays up unless the room below is plainly better.
    const up = drop === 'up' ? fitsUp || roomUp >= roomDown : !fitsDown && roomUp > roomDown;
    const room = Math.max(96, up ? roomUp : roomDown);
    // Taller than the room it picked: the panel is capped and scrolls, never past the window's edge.
    p.style.maxHeight = `${Math.min(natural, room)}px`;
    const left = Math.min(Math.max(edge, align === 'right' ? tb.right - pb.width : tb.left), window.innerWidth - pb.width - edge);
    setStyle({ left, top: up ? tb.top - Math.min(natural, room) - gap : tb.bottom + gap, up });
    setPlaced(true);
  }, [align, drop]);

  useLayoutEffect(() => {
    // A sheet carries its own place; the trigger's coordinates mean nothing there. Flipping the
    // axis while the menu is open re-runs this, so a phone turned sideways gets placed again.
    if (!open) return;
    if (sheet) {
      // The node is the panel's, still wearing the inline geometry the wide layout gave it:
      // a flip down to the phone must not carry that cap into the sheet.
      if (sheetRef.current) sheetRef.current.style.maxHeight = '';
      return;
    }
    place();
  }, [open, place, sheet]);

  // Content can arrive after the open (the context readout measures itself, a list
  // loads): the panel is re-anchored as its size changes, so a menu flipped up grows
  // toward the top, never over its own trigger or past the window's edge.
  useEffect(() => {
    const p = panel.current;
    // The sheet carries its own place: watching it would run the panel's placement against a
    // trigger it does not follow. The axis is a dep, so a flip while open re-reads the mode.
    if (!open || sheet || !p || typeof ResizeObserver === 'undefined') return;
    const observer = new ResizeObserver(() => place());
    observer.observe(p);
    return () => observer.disconnect();
  }, [open, place, sheet]);

  // An outside click closes; so do Escape and a scroll, which moves the trigger away.
  useEffect(() => {
    // Only while open: a closed menu must not answer Escape for the dialog around it.
    if (!open) return;
    const away = (e: PointerEvent) => {
      const el = trigger.current;
      // "Away" is away from what is on screen: on a phone the items live in the sheet, in a
      // portal, and testing only the panel ref would call every tap on one an outside click.
      const pop = (sheet ? sheetRef : panel).current;
      if (e.target instanceof Node && !pop?.contains(e.target) && !el?.contains(e.target as Node)) close();
    };
    const key = (e: KeyboardEvent) => {
      if (e.key !== 'Escape') return;
      // Inside a native modal the Escape belongs to the menu first: left to the default the
      // dialog's cancel would close the whole sheet along with the menu.
      if (trigger.current?.closest('dialog')) e.preventDefault();
      close();
      trigger.current?.focus();
    };
    document.addEventListener('pointerdown', away);
    document.addEventListener('keydown', key);
    // The trigger moves with the page: the panel follows it.
    window.addEventListener('scroll', place, true);
    window.addEventListener('resize', place);
    return () => {
      document.removeEventListener('pointerdown', away);
      document.removeEventListener('keydown', key);
      window.removeEventListener('scroll', place, true);
      window.removeEventListener('resize', place);
    };
  }, [open, close, place, sheet]);

  // A swipe down dismisses the sheet. Nothing else needs watching: the handle is drawn, and the
  // backdrop takes a tap.
  const drag = useRef<number | null>(null);

  return (
    <div className={cx('menu', align === 'left' ? 'menu-left' : 'menu-right', style.up && 'menu-up')}>
      <button
        ref={trigger}
        type="button"
        className={cx('menu-trigger', summary ? 'free' : undefined)}
        data-tip={label}
        aria-label={label}
        aria-haspopup="menu"
        aria-expanded={open}
        onClick={(event) => {
          if (open) close();
          else {
            setPortal(event.currentTarget.closest<HTMLElement>('dialog') ?? document.body);
            setOpen(true);
            onOpen?.();
          }
        }}
      >
        {summary ?? icon ?? <Ellipsis size={15} />}
      </button>
      {open && sheet && createPortal(<div className="sheet-scrim" onClick={close} />, portal)}
      {open &&
        createPortal(
          <div
            ref={sheet ? sheetRef : panel}
            className={cx('menu-pop', panelClassName, sheet && 'sheet')}
            style={sheet ? undefined : { left: style.left, top: style.top, visibility: placed ? undefined : 'hidden' }}
            onTouchStart={
              sheet
                ? (ev) => {
                    drag.current = ev.touches[0].clientY;
                  }
                : undefined
            }
            onTouchMove={
              sheet
                ? (ev) => {
                    const from = drag.current;
                    if (from === null) return;
                    const el = sheetRef.current;
                    if (el) el.style.transform = `translateY(${Math.max(0, ev.touches[0].clientY - from)}px)`;
                  }
                : undefined
            }
            onTouchEnd={
              sheet
                ? (ev) => {
                    const from = drag.current;
                    drag.current = null;
                    if (sheetRef.current) sheetRef.current.style.transform = '';
                    // A third of the sheet, and only downwards: a tap that travels is not a swipe.
                    if (from !== null && ev.changedTouches[0].clientY - from > 80) close();
                  }
                : undefined
            }
            onClick={() => {
              if (!keepOpen) close();
            }}
          >
            {sheet && <div className="sheet-handle" aria-hidden />}
            {children}
          </div>,
          portal,
        )}
    </div>
  );
}
