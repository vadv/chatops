// The one-field dialog: askText() resolves the trimmed answer on submit, null on
// cancel, and an answer that breaks the rule cannot be submitted at all.

import { act, fireEvent, render, screen } from '@testing-library/react';
import { expect, it } from 'vitest';
import { askText } from '../../lib/askText';
import { TextPromptHost } from './Dialog';

it('answers with the typed value, trimmed, on Enter', async () => {
  render(<TextPromptHost />);
  let answer: Promise<string | null>;
  act(() => {
    answer = askText({ title: 'New file', label: 'Path', initial: 'notes/', verb: 'Create' });
  });
  const input = await screen.findByRole('textbox', { name: 'Path' });
  fireEvent.change(input, { target: { value: '  notes/todo.md  ' } });
  await act(async () => {
    fireEvent.submit(input.closest('form')!);
    await expect(answer!).resolves.toBe('notes/todo.md');
  });
  expect(document.querySelector('dialog[open]')).toBeNull();
});

it('cancel resolves null and saves nothing', async () => {
  render(<TextPromptHost />);
  let answer: Promise<string | null>;
  act(() => {
    answer = askText({ title: 'New prompt', label: 'Id', initial: 'my-prompt', verb: 'Create' });
  });
  await screen.findByRole('textbox', { name: 'Id' });
  await act(async () => {
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    await expect(answer!).resolves.toBeNull();
  });
});

it('a rule broken shows why and disables the submit', async () => {
  render(<TextPromptHost />);
  act(() => {
    void askText({
      title: 'New prompt',
      label: 'Id',
      initial: 'my-prompt',
      verb: 'Create',
      validate: (v) => (/^[a-z0-9_-]+$/.test(v.trim()) ? null : 'lowercase only'),
    });
  });
  const input = await screen.findByRole('textbox', { name: 'Id' });
  const submit = screen.getByRole('button', { name: 'Create' });
  expect(submit).toBeEnabled();
  fireEvent.change(input, { target: { value: 'Not An Id' } });
  expect(submit).toBeDisabled();
  expect(screen.getByText('lowercase only')).toBeTruthy();
  fireEvent.change(input, { target: { value: 'good-id' } });
  expect(submit).toBeEnabled();
});
