// A dropdown stays inside the window: it turns up when the bottom is near, and
// closes on an outside click, on Escape and after a choice.

import { fireEvent, render, screen } from '@testing-library/react';
import { expect, it, vi } from 'vitest';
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
