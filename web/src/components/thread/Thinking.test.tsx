// The model's reasoning: open while the turn runs, so a short thought can still be read;
// folded to a quiet disclosure once the turn is over; a click always wins.

import { fireEvent, render, screen } from '@testing-library/react';
import { describe, expect, it } from 'vitest';
import { Thinking } from './Thinking';

const text = 'The user wants a shell.\nI will open one in ubuntu.';

const head = () => screen.getByRole('button', { name: /Thinking|Thought/ });
const expanded = () => head().getAttribute('aria-expanded');

describe('Thinking', () => {
  it('is open while it streams', () => {
    render(<Thinking text={text.slice(0, 10)} live open />);
    expect(expanded()).toBe('true');
    expect(screen.getByText('Thinking')).toBeInTheDocument();
    expect(screen.getByText('3 words')).toBeInTheDocument();
  });

  it('keeps a previous thought open while it is in the window', () => {
    render(<Thinking text={text} live={false} open ms={526} />);
    expect(expanded()).toBe('true');
    expect(screen.getByText('Thought')).toBeInTheDocument();
    expect(screen.getByText('526 ms')).toBeInTheDocument();
    expect(screen.getByText(/The user wants a shell/)).toBeVisible();
  });

  it('folds once the turn is over, the header leaks no thought', () => {
    render(<Thinking text={text} live={false} open={false} ms={526} />);
    expect(expanded()).toBe('false');
    // The header keeps the label, the duration and the chevron — no preview, no word count.
    expect(head()).not.toHaveTextContent(/The user wants/);
    expect(screen.queryByText('11 words')).not.toBeInTheDocument();
    // A click still reveals it.
    fireEvent.click(head());
    expect(expanded()).toBe('true');
    expect(screen.getByText('11 words')).toBeInTheDocument();
    expect(screen.getByText(/The user wants a shell/)).toBeVisible();
  });

  it('follows the preference, but a click always wins', () => {
    const { rerender } = render(<Thinking text={text} live open={false} />);
    expect(expanded()).toBe('false');
    fireEvent.click(head());
    expect(expanded()).toBe('true');
    rerender(<Thinking text={text} live={false} open={false} />);
    expect(expanded()).toBe('true');
    fireEvent.click(head());
    expect(expanded()).toBe('false');
  });

  it('holds the selected text and tail height through deltas and a tool call until reading resumes', () => {
    const { container, rerender } = render(<Thinking text="start" live open />);
    rerender(<Thinking text="start" live open paused />);
    rerender(<Thinking text="start plus more" live={false} open paused />);
    expect(container.querySelector('.thinking-tail.current')?.textContent).toBe('start');
    rerender(<Thinking text="start plus more" live={false} open />);
    expect(container.querySelector('.thinking-tail.current')).toBeNull();
    expect(container.querySelector('.thinking-tail')?.textContent).toBe('start plus more');
  });

  it('shows dots until the first words arrive', () => {
    const { container } = render(<Thinking text="" live open />);
    expect(container.querySelector('.dots')).toBeInTheDocument();
  });
});
