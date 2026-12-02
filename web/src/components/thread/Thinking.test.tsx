// The model's reasoning: open while the turn runs, so a short thought can still be read;
// folded to a preview once the turn is over; a click always wins.

import { fireEvent, render, screen } from '@testing-library/react';
import { describe, expect, it } from 'vitest';
import { Thinking } from './Thinking';

const text = 'The user wants a shell.\nI will open one in ubuntu.';

const head = () => screen.getByRole('button', { name: /Thinking|Thought/ });
const expanded = () => head().getAttribute('aria-expanded');

describe('Thinking', () => {
  it('is open while it streams', () => {
    render(<Thinking text={text.slice(0, 10)} live turnLive open={true} />);
    expect(expanded()).toBe('true');
    expect(screen.getByText('Thinking')).toBeInTheDocument();
  });

  it('stays open after it is over, as long as the turn runs', () => {
    render(<Thinking text={text} live={false} turnLive open={true} ms={526} />);
    expect(expanded()).toBe('true');
    expect(screen.getByText('Thought')).toBeInTheDocument();
    expect(screen.getByText('526 ms')).toBeInTheDocument();
    expect(screen.getByText(/The user wants a shell/)).toBeVisible();
  });

  it('folds to a preview once the turn is over', () => {
    render(<Thinking text={text} live={false} turnLive={false} open={true} ms={526} />);
    expect(expanded()).toBe('false');
    expect(screen.getByText('The user wants a shell.')).toBeInTheDocument();
  });

  it('follows the preference, but a click always wins', () => {
    const { rerender } = render(<Thinking text={text} live turnLive open={false} />);
    expect(expanded()).toBe('false');
    fireEvent.click(head());
    expect(expanded()).toBe('true');
    rerender(<Thinking text={text} live={false} turnLive={false} open={true} />);
    expect(expanded()).toBe('true');
    fireEvent.click(head());
    expect(expanded()).toBe('false');
  });

  it('shows dots until the first words arrive', () => {
    const { container } = render(<Thinking text="" live turnLive open={true} />);
    expect(container.querySelector('.dots')).toBeInTheDocument();
  });
});
