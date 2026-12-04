import { describe, expect, it } from 'vitest';
import { copyName } from './Model';

// The service refuses two providers with one name, and it refuses at save time. A clone has to
// arrive with a name the list is not already using.
describe('copyName', () => {
  it('adds one word to the original', () => {
    expect(copyName('ubuntu/qwen38', ['ubuntu/qwen38'])).toBe('ubuntu/qwen38 copy');
  });

  it('steps past a name the list already holds', () => {
    expect(copyName('glm', ['glm', 'glm copy'])).toBe('glm copy 2');
    expect(copyName('glm', ['glm', 'glm copy', 'glm copy 2'])).toBe('glm copy 3');
  });

  it('does not stack the word, and takes a free earlier slot', () => {
    expect(copyName('glm copy', ['glm copy'])).toBe('glm copy 2');
    // The base of `glm copy 4` is `glm`, and `glm copy` is free, so there is no reason to skip it.
    expect(copyName('glm copy 4', ['glm copy 4'])).toBe('glm copy');
  });

  it('still names a copy of a row nobody has named yet', () => {
    expect(copyName('   ', [])).toBe('provider copy');
  });

  it('ignores whitespace when deciding what is taken', () => {
    expect(copyName('glm ', ['glm', 'glm copy'])).toBe('glm copy 2');
  });
});
