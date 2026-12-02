import { defineConfig } from 'vitest/config';
import react from '@vitejs/plugin-react';

// The tests run in jsdom with the page's own matchMedia; everything else is the build's.
export default defineConfig({
  plugins: [react()],
  test: {
    environment: 'jsdom',
    setupFiles: ['./src/test/setup.ts'],
    include: ['src/**/*.test.{ts,tsx}'],
    css: false,
    restoreMocks: true,
  },
});
