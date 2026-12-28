import { describe, expect, it } from 'vitest';
import { cloneCard, copyName } from './Model';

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

// A clone must inherit the key of the row it was copied from, not of the first row on its URL:
// two rows can share a server and hold different keys, and the hint shown is the row's own.
describe('cloneCard', () => {
  const source = {
    id: 'src',
    name: 'second',
    base_url: 'https://shared.example/v1',
    model: 'glm-5.3',
    context_window: 200000,
    max_output_tokens: 8192,
    temperature: 1,
    extra_body: '{}',
    images: false,
    volatile_tail: true,
    mock: false,
    key: '',
    dropKey: false,
    keyHint: '…2222',
    models: null,
    error: null,
    testing: false,
  };

  it('names its source and carries no key of its own', () => {
    const clone = cloneCard(source, ['first', 'second']);
    expect(clone.name).toBe('second copy');
    expect(clone.inheritFrom).toBe('second');
    expect(clone.key).toBe('');
    expect(clone.keyHint).toBeNull();
    expect(clone.id).not.toBe(source.id);
  });

  it('inherits by the saved name when the source was renamed', () => {
    const clone = cloneCard({ ...source, name: 'second renamed', previousName: 'second' }, []);
    expect(clone.inheritFrom).toBe('second');
    expect(clone.previousName).toBeUndefined();
  });

  it('cloning an unsaved clone keeps inheriting from the same stored row', () => {
    const first = cloneCard(source, ['second']);
    const second = cloneCard(first, ['second', first.name]);
    expect(second.inheritFrom).toBe('second');
    expect(second.key).toBe('');
  });

  it('carries a typed key over instead of naming a row the service has never seen', () => {
    const clone = cloneCard({ ...source, key: 'sk-typed-1234' }, ['second']);
    expect(clone.key).toBe('sk-typed-1234');
    expect(clone.inheritFrom).toBeUndefined();
  });

  it('keeps a pending removal a removal', () => {
    const clone = cloneCard({ ...source, dropKey: true }, ['second']);
    expect(clone.dropKey).toBe(true);
    expect(clone.inheritFrom).toBeUndefined();
  });

  it('keeps the server and the numbers of the source', () => {
    const clone = cloneCard(source, ['second']);
    expect(clone.base_url).toBe(source.base_url);
    expect(clone.model).toBe(source.model);
    expect(clone.context_window).toBe(source.context_window);
  });
});
