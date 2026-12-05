import { describe, expect, it } from 'vitest';
import source from '../../public/push-sw.js?raw';

// This worker must never become an application cache: the binary and its embedded SPA are
// deployed together, and a cached bundle would break that contract.
describe('the push-only service worker', () => {
  it('handles push and clicks without intercepting application requests', () => {
    expect(source).toContain("addEventListener('push'");
    expect(source).toContain("addEventListener('notificationclick'");
    expect(source).not.toContain("addEventListener('fetch'");
    expect(source).not.toContain('caches.');
  });
});
