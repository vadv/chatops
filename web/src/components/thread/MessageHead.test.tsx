// The head of a message: the name of the side that wrote it, and the copy button that
// only a finished message gets.

import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import { copyText } from '../../lib/clipboard';
import { toast } from '../../lib/toasts';
import { MessageHead } from './MessageHead';

vi.mock('../../lib/clipboard', () => ({ copyText: vi.fn() }));
vi.mock('../../lib/toasts', () => ({ toast: vi.fn() }));

describe('MessageHead', () => {
  it('names the side of the thread', () => {
    const { container, unmount } = render(<MessageHead who="You" text={'hello'} />);
    expect(container.querySelector('.message-head .tl-who')?.textContent).toBe('You');
    unmount();
    const second = render(<MessageHead who="Assistant" text={'answer'} />);
    expect(second.container.querySelector('.message-head .step-author')?.textContent).toBe('Assistant');
  });

  it('copies the text and shows the Check for 1.5s', async () => {
    vi.mocked(copyText).mockImplementation(() => Promise.resolve());
    const { container } = render(<MessageHead who="You" text={'hello'} />);
    fireEvent.click(screen.getByRole('button', { name: 'Copy message' }));
    expect(copyText).toHaveBeenCalledWith('hello');
    await waitFor(() => expect(container.querySelector('.message-copy .lucide-check')).toBeInTheDocument());
    // The Check is the Copy icon again once the 1.5s are up.
    await waitFor(() => expect(container.querySelector('.message-copy .lucide-copy')).toBeInTheDocument(), {
      timeout: 3_000,
    });
  });

  it('toasts and keeps the Copy icon when the clipboard fails', async () => {
    vi.mocked(copyText).mockRejectedValue(new Error('denied'));
    const { container } = render(<MessageHead who="Assistant" text={'answer'} />);
    fireEvent.click(screen.getByRole('button', { name: 'Copy message' }));
    await waitFor(() => expect(toast).toHaveBeenCalledWith('Could not copy', 'error'));
    expect(container.querySelector('.message-copy .lucide-copy')).toBeInTheDocument();
  });

  it('has no copy button while the message is live or empty', () => {
    const { container, unmount } = render(<MessageHead who="Assistant" text={'streaming…'} live />);
    expect(container.querySelector('.step-author')).toHaveTextContent('Assistant');
    expect(screen.queryByRole('button')).not.toBeInTheDocument();
    unmount();
    const { container: empty } = render(<MessageHead who="You" text={'   '} />);
    expect(empty.querySelector('.tl-who')).toHaveTextContent('You');
    expect(screen.queryByRole('button')).not.toBeInTheDocument();
  });
});
