// Copying has two ways: the async clipboard API where the page is secure, and the
// old way everywhere else — on plain http the API is simply absent.

import { afterEach, expect, it, vi } from 'vitest';
import { copyText } from './clipboard';

afterEach(() => {
  vi.restoreAllMocks();
  Reflect.deleteProperty(navigator, 'clipboard');
  Reflect.deleteProperty(document, 'execCommand');
});

it('uses the clipboard API where there is one', async () => {
  const write = vi.fn().mockResolvedValue(undefined);
  Object.assign(navigator, { clipboard: { writeText: write } });
  await copyText('hello');
  expect(write).toHaveBeenCalledWith('hello');
});

it('falls back to the old way when the API is missing', async () => {
  const exec = vi.fn().mockReturnValue(true);
  Object.assign(document, { execCommand: exec });
  await copyText('hello');
  expect(exec).toHaveBeenCalledWith('copy');
  // The hidden textarea it copies through leaves with it.
  expect(document.querySelector('textarea')).toBeNull();
});

it('falls back to the old way when the API refuses', async () => {
  const write = vi.fn().mockRejectedValue(new Error('denied'));
  const exec = vi.fn().mockReturnValue(true);
  Object.assign(navigator, { clipboard: { writeText: write } });
  Object.assign(document, { execCommand: exec });
  await copyText('hello');
  expect(write).toHaveBeenCalledOnce();
  expect(exec).toHaveBeenCalledWith('copy');
});
