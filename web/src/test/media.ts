// A media query list as the page's code uses it: `matches` to read, `addEventListener`
import { vi } from 'vitest';
// to hear of a change. The system's answer is whatever the test says it is.
export function mockMedia(answer: (query: string) => boolean): ReturnType<typeof vi.fn> & ((query: string) => MediaQueryList) {
  const make = (query: string): MediaQueryList =>
    ({
      matches: answer(query),
      media: query,
      onchange: null,
      addEventListener: () => {},
      removeEventListener: () => {},
      addListener: () => {},
      removeListener: () => {},
      dispatchEvent: () => false,
    }) as unknown as MediaQueryList;
  return vi.fn(make);
}
