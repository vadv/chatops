// Old addresses are answered, not 404'd (§15, §16 risks).
import { describe, expect, it } from 'vitest';
import { chatRedirect } from './redirect';

const q = (s: string) => new URLSearchParams(s);

describe('the redirect from the two deleted surfaces', () => {
  it('opens a chat on the thread the operator was last in', () => {
    expect(chatRedirect(['c', 'c1'], q(''), 't9')).toBe('/t/t9');
  });

  it('leaves a chat with no threads alone rather than inventing one', () => {
    expect(chatRedirect(['c', 'c1'], q(''), null)).toBeNull();
  });

  it('answers each deleted tab with the place that thing lives now', () => {
    expect(chatRedirect(['c', 'c1'], q('tab=threads'), 't9')).toBe('/t/t9');
    expect(chatRedirect(['c', 'c1'], q('tab=settings'), 't9')).toBe('/c/c1/settings');
    expect(chatRedirect(['c', 'c1'], q('tab=tools'), 't9')).toBe('/c/c1/settings');
    expect(chatRedirect(['c', 'c1'], q('tab=secrets'), 't9')).toBe('/c/c1/settings');
  });

  it('leaves the settings sheet where it is, so opening it does not loop', () => {
    expect(chatRedirect(['c', 'c1', 'settings'], q(''), 't9')).toBeNull();
  });

  it('touches nothing outside a chat', () => {
    expect(chatRedirect(['t', 't9'], q(''), 't9')).toBeNull();
    expect(chatRedirect([], q(''), null)).toBeNull();
  });
});
