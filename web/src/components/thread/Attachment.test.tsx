import { fireEvent, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { Attachment } from './Attachment';

beforeEach(() => {
  localStorage.setItem('chat.key', 'k');
  URL.createObjectURL = vi.fn(() => 'blob:one');
  URL.revokeObjectURL = vi.fn();
  vi.stubGlobal(
    'fetch',
    vi.fn(async () => new Response(new Blob([new Uint8Array([1])], { type: 'image/png' }), { status: 200 })),
  );
});
afterEach(() => vi.unstubAllGlobals());

it('shows an attached image from the workspace and opens it whole', async () => {
  render(<Attachment chat="c1" path="attachments/shot.png" />);
  const thumb = await screen.findByRole('button', { name: 'Open shot.png' });
  expect(thumb.querySelector('img')).toHaveAttribute('src', 'blob:one');
  fireEvent.click(thumb);
  expect(screen.getByRole('dialog').querySelector('.attached-full')).toBeInTheDocument();
});

it('names a file it cannot picture, and does not fetch it', () => {
  render(<Attachment chat="c1" path="attachments/dump.sql" />);
  expect(screen.getByText('dump.sql')).toBeInTheDocument();
  // A thread of 30 MiB uploads must not pull every byte in to show a name.
  expect(vi.mocked(globalThis.fetch)).not.toHaveBeenCalled();
});
