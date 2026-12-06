import { defineConfig } from 'vitest/config';
import react from '@vitejs/plugin-react';

// The tests run in jsdom with the page's own matchMedia; everything else is the build's.
// The CSS pipeline is on so a test can read a stylesheet as text (`tokens.css?raw`):
// with it off, vitest hands every .css module back empty, raw or not.
export default defineConfig({
  plugins: [react()],
  test: {
    environment: 'jsdom',
    setupFiles: ['./src/test/setup.ts'],
    include: ['src/**/*.test.{ts,tsx}'],
    css: true,
    restoreMocks: true,
  },
});
