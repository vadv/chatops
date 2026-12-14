// A dropdown stays inside the window: it turns up when the bottom is near, and
// closes on an outside click, on Escape and after a choice.

import { fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { mockMedia } from '../../test/media';
import { Menu } from './Menu';

function openMenu() {
  fireEvent.click(screen.getByRole('button', { name: 'Actions' }));
}

/** jsdom lays nothing out: the boxes are said by hand. */
function boxes(panel: HTMLElement, panelBox: Partial<DOMRect>, triggerBox: Partial<DOMRect>) {
  vi.spyOn(panel, 'getBoundingClientRect').mockReturnValue(panelBox as DOMRect);
  vi.spyOn(panel, 'scrollHeight', 'get').mockReturnValue(panelBox.height ?? 0);
  const trigger = screen.getByRole('button', { name: 'Actions' });
  vi.spyOn(trigger, 'getBoundingClientRect').mockReturnValue(triggerBox as DOMRect);
}

it('turns up when the panel would run past the bottom of the window', () => {
  render(
    <Menu label="Actions">
      <button type="button">One</button>
    </Menu>,
  );
  Object.defineProperty(window, 'innerHeight', { value: 400, configurable: true });
  openMenu();
  const panel = document.querySelector<HTMLElement>('.menu-pop')!;
  // Room below: the panel goes down, right-aligned to its trigger.
  boxes(panel, { top: 206, bottom: 306, height: 100, width: 120 }, { top: 180, bottom: 206, right: 300, left: 180 });
  fireEvent(window, new Event('resize'));
  expect(panel.style.top).toBe('212px');
  expect(panel.style.left).toBe('180px');
  // No room below, room above: it turns up.
  boxes(panel, { top: 244, bottom: 344, height: 100, width: 120 }, { top: 350, bottom: 376, right: 300, left: 180 });
  fireEvent(window, new Event('resize'));
  expect(panel.style.top).toBe('244px');
  // Taller than the room above it: it is capped to that room and scrolls instead of
  // leaving the window — the panel sits at the window's edge, not past it.
  boxes(panel, { top: 20, bottom: 20, height: 500, width: 120 }, { top: 300, bottom: 326, right: 300, left: 180 });
  fireEvent(window, new Event('resize'));
  expect(panel.style.maxHeight).toBe('286px');
  expect(panel.style.top).toBe('8px');
});

it('closes on an outside click, on Escape, and after a choice', () => {
  const onPick = vi.fn();
  render(
    <div>
      <Menu label="Actions">
        <button type="button" onClick={onPick}>
          One
        </button>
      </Menu>
      <button type="button">Outside</button>
    </div>,
  );
  const panel = () => document.querySelector('.menu-pop');
  openMenu();
  expect(panel()).toBeTruthy();
  fireEvent.click(screen.getByRole('button', { name: 'One' }));
  expect(onPick).toHaveBeenCalledOnce();
  expect(panel()).toBeNull();
  openMenu();
  fireEvent.keyDown(document, { key: 'Escape' });
  expect(panel()).toBeNull();
  openMenu();
  fireEvent.pointerDown(screen.getByRole('button', { name: 'Outside' }));
  expect(panel()).toBeNull();
});

it('portals into the dialog it was opened in, so the modal does not hide it', () => {
  render(
    <dialog open>
      <Menu label="Actions">
        <button type="button">One</button>
      </Menu>
    </dialog>,
  );
  const dialog = document.querySelector('dialog')!;
  openMenu();
  expect(document.querySelector<HTMLElement>('.menu-pop')!.parentElement).toBe(dialog);
});

it('closes on Escape, and protects the dialog around it from the cancel', () => {
  render(
    <div>
      <Menu label="Plain">
        <button type="button">One</button>
      </Menu>
      <dialog open>
        <Menu label="In dialog">
          <button type="button">Two</button>
        </Menu>
      </dialog>
    </div>,
  );
  fireEvent.click(screen.getByRole('button', { name: 'Plain' }));
  // No dialog around it: the keydown is left alone.
  expect(fireEvent.keyDown(document, { key: 'Escape' })).toBe(true);
  expect(document.querySelector('.menu-pop')).toBeNull();
  fireEvent.click(screen.getByRole('button', { name: 'In dialog' }));
  // Inside a native modal the prevented keydown is what keeps the dialog's cancel from
  // closing the whole sheet along with the menu.
  expect(fireEvent.keyDown(document, { key: 'Escape' })).toBe(false);
  expect(document.querySelector('.menu-pop')).toBeNull();
});

it('stays open across clicks when it holds an editor, not a list of commands', () => {
  render(
    <Menu label="Actions" keepOpen>
      <input aria-label="Field" />
    </Menu>,
  );
  openMenu();
  fireEvent.click(screen.getByRole('textbox', { name: 'Field' }));
  expect(document.querySelector('.menu-pop')).toBeTruthy();
});

// §10.3: on the compact axis the same menu comes up as a sheet.
describe('a menu on a phone', () => {
  const phone = (yes: boolean) => {
    window.matchMedia = mockMedia((q) => yes && q.includes('max-width: 700px')) as unknown as typeof window.matchMedia;
  };

  afterEach(() => phone(false));

  it('is a sheet with a handle, and does not place itself against the trigger', () => {
    phone(true);
    render(
      <Menu label="Actions">
        <button type="button">One</button>
      </Menu>,
    );
    openMenu();
    const panel = document.querySelector<HTMLElement>('.menu-pop')!;
    expect(panel.classList.contains('sheet')).toBe(true);
    expect(panel.querySelector('.sheet-handle')).not.toBeNull();
    // No inline position: the sheet is the bottom edge, and a `left` left over from a wide screen
    // would pull it sideways.
    expect(panel.style.left).toBe('');
    expect(panel.style.top).toBe('');
  });

  it('closes on a swipe down, and stays on a shorter drag', () => {
    phone(true);
    render(
      <Menu label="Actions">
        <button type="button">One</button>
      </Menu>,
    );
    openMenu();
    const panel = document.querySelector<HTMLElement>('.menu-pop')!;
    fireEvent.touchStart(panel, { touches: [{ clientY: 600 }] });
    fireEvent.touchMove(panel, { touches: [{ clientY: 660 }] });
    expect(panel.style.transform).toContain('60px');
    fireEvent.touchEnd(panel, { changedTouches: [{ clientY: 660 }] });
    expect(document.querySelector('.menu-pop')).not.toBeNull();

    fireEvent.touchStart(panel, { touches: [{ clientY: 300 }] });
    fireEvent.touchEnd(panel, { changedTouches: [{ clientY: 420 }] });
    expect(document.querySelector('.menu-pop')).toBeNull();
  });

  it('selects on a tap — a pointerdown inside the sheet is not an outside click', () => {
    phone(true);
    const onPick = vi.fn();
    render(
      <Menu label="Actions">
        <button type="button" onClick={onPick}>
          One
        </button>
      </Menu>,
    );
    openMenu();
    // A real tap arrives as pointerdown then click, and the sheet is a portal on the body:
    // if "away" reads only the panel ref, the pointerdown unmounts the sheet and the click
    // never lands on the item.
    const item = screen.getByRole('button', { name: 'One' });
    fireEvent.pointerDown(item);
    expect(document.querySelector('.menu-pop')).not.toBeNull();
    fireEvent.click(item);
    expect(onPick).toHaveBeenCalledOnce();
    expect(document.querySelector('.menu-pop')).toBeNull();
  });

  it('portals the sheet and its scrim into the dialog around it', () => {
    phone(true);
    render(
      <dialog open>
        <Menu label="Actions">
          <button type="button">One</button>
        </Menu>
      </dialog>,
    );
    const dialog = document.querySelector('dialog')!;
    openMenu();
    expect(document.querySelector<HTMLElement>('.menu-pop')!.parentElement).toBe(dialog);
    expect(document.querySelector<HTMLElement>('.sheet-scrim')!.parentElement).toBe(dialog);
  });

  it('is a panel with a place on a wide screen', () => {
    phone(false);
    render(
      <Menu label="Actions">
        <button type="button">One</button>
      </Menu>,
    );
    openMenu();
    const panel = document.querySelector<HTMLElement>('.menu-pop')!;
    expect(panel.classList.contains('sheet')).toBe(false);
    expect(panel.querySelector('.sheet-handle')).toBeNull();
  });
});
