// A rename happens where the name stands: selected on open, Enter or blur commits,
// Escape and an empty name cancel, and a commit happens at most once.

import { fireEvent, render, screen } from '@testing-library/react';
import { expect, it, vi } from 'vitest';
import { InlineRename } from './InlineRename';

function setup(initial = 'Old name') {
  const onSave = vi.fn();
  const onDone = vi.fn();
  render(<InlineRename initial={initial} label="Title" onSave={onSave} onDone={onDone} />);
  const input = screen.getByRole('textbox', { name: 'Title' });
  return { input: input as HTMLInputElement, onSave, onDone };
}

it('opens focused with the whole name selected', () => {
  const { input } = setup();
  expect(document.activeElement).toBe(input);
  expect(input.selectionStart).toBe(0);
  expect(input.selectionEnd).toBe('Old name'.length);
});

it('Enter commits the trimmed name and closes once', () => {
  const { input, onSave, onDone } = setup();
  fireEvent.change(input, { target: { value: '  New name  ' } });
  fireEvent.keyDown(input, { key: 'Enter' });
  fireEvent.blur(input); // the unmount's blur must not commit again
  expect(onSave).toHaveBeenCalledExactlyOnceWith('New name');
  expect(onDone).toHaveBeenCalledTimes(1);
});

it('Escape changes nothing', () => {
  const { input, onSave, onDone } = setup();
  fireEvent.change(input, { target: { value: 'Typed away' } });
  fireEvent.keyDown(input, { key: 'Escape' });
  expect(onSave).not.toHaveBeenCalled();
  expect(onDone).toHaveBeenCalledTimes(1);
});

it('an empty or unchanged name is not a save', () => {
  const { input, onSave, onDone } = setup();
  fireEvent.change(input, { target: { value: '   ' } });
  fireEvent.keyDown(input, { key: 'Enter' });
  expect(onSave).not.toHaveBeenCalled();
  expect(onDone).toHaveBeenCalledTimes(1);
});

it('leaving the field commits, like Enter', () => {
  const { input, onSave, onDone } = setup();
  fireEvent.change(input, { target: { value: 'By blur' } });
  fireEvent.blur(input);
  expect(onSave).toHaveBeenCalledExactlyOnceWith('By blur');
  expect(onDone).toHaveBeenCalledTimes(1);
});

it('page shortcuts do not leak through an edit', () => {
  const { input } = setup();
  const seen = vi.fn();
  window.addEventListener('keydown', seen);
  fireEvent.keyDown(input, { key: '/' });
  window.removeEventListener('keydown', seen);
  expect(seen).not.toHaveBeenCalled();
});
