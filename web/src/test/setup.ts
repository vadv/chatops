// What jsdom lacks that the page uses: the media queries the theme and the layout ask,
// and the observers the terminals and the timeline mount.
import '@testing-library/jest-dom/vitest';
import { cleanup } from '@testing-library/react';
import { afterEach } from 'vitest';
import { mockMedia } from './media';

// Without Vitest's globals the library does not unmount after each test by itself.
afterEach(() => cleanup());

window.matchMedia = mockMedia(() => false) as unknown as typeof window.matchMedia;

class ResizeObserverMock {
  observe() {}
  unobserve() {}
  disconnect() {}
}
window.ResizeObserver = ResizeObserverMock;

// jsdom has the <dialog> element but neither of its methods: opening is the attribute, as far as it goes here.
HTMLDialogElement.prototype.showModal = function () {
  this.setAttribute('open', '');
};
HTMLDialogElement.prototype.close = function () {
  this.removeAttribute('open');
};

// jsdom has no scrolling at all: an element scrolled into view stays where it is.
Element.prototype.scrollIntoView = function () {};

if (!window.requestAnimationFrame) {
  window.requestAnimationFrame = (cb: FrameRequestCallback) => setTimeout(() => cb(performance.now()), 0) as unknown as number;
  window.cancelAnimationFrame = (id: number) => clearTimeout(id);
}
