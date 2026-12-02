// One tooltip layer for every data-tip: shown after a moment on hover or focus,
// gone on leave — never for a hop between children of the same control.

import { act, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import { Tooltips } from './Tooltip';

const tip = () => document.querySelector('.tip');

afterEach(() => {
  vi.useRealTimers();
});

it("shows the control's text after a moment, and hides it on leave", () => {
  vi.useFakeTimers();
  render(
    <>
      <Tooltips />
      <button type="button" data-tip="What it does">
        One
      </button>
    </>,
  );
  const one = screen.getByRole('button', { name: 'One' });
  fireEvent.pointerOver(one);
  expect(tip()).toBeNull();
  act(() => vi.advanceTimersByTime(400));
  expect(tip()?.textContent).toBe('What it does');
  fireEvent.pointerOut(one, { relatedTarget: document.body });
  expect(tip()).toBeNull();
});

it('stays for a hop between children of the same control', () => {
  vi.useFakeTimers();
  render(
    <>
      <Tooltips />
      <button type="button" data-tip="What it does">
        <span>One</span>
      </button>
    </>,
  );
  const one = screen.getByRole('button', { name: 'One' });
  fireEvent.pointerOver(one);
  act(() => vi.advanceTimersByTime(400));
  expect(tip()).toBeTruthy();
  // Out of the span, into the button itself: not a leave.
  fireEvent.pointerOut(screen.getByText('One'), { relatedTarget: one });
  expect(tip()).toBeTruthy();
});

it('says nothing over a control whose own popover is open', () => {
  vi.useFakeTimers();
  render(
    <>
      <Tooltips />
      <button type="button" data-tip="What it does" aria-expanded="true">
        One
      </button>
    </>,
  );
  const one = screen.getByRole('button', { name: 'One' });
  fireEvent.pointerOver(one);
  fireEvent.focusIn(one);
  act(() => vi.advanceTimersByTime(400));
  expect(tip()).toBeNull();
});

it('hides on a scroll, wherever the pointer is', () => {
  vi.useFakeTimers();
  render(
    <>
      <Tooltips />
      <button type="button" data-tip="What it does">
        One
      </button>
    </>,
  );
  fireEvent.pointerOver(screen.getByRole('button', { name: 'One' }));
  act(() => vi.advanceTimersByTime(400));
  expect(tip()).toBeTruthy();
  fireEvent.scroll(window);
  expect(tip()).toBeNull();
});
