import { defineConfig } from 'vite';
import react from '@vitejs/plugin-react';

// `vite dev` talks to a locally running service; `vite build` fills dist/,
// which the Rust binary embeds (release) or serves from disk (debug).
export default defineConfig({
  plugins: [react()],
  // CHAT_API points the dev server at another instance — e.g. a scratch one on 7879,
  // so trying things out never touches the service the operator is working in.
  server: { proxy: { '/api': process.env.CHAT_API ?? 'http://127.0.0.1:7878' } },
  build: {
    target: 'esnext',
    sourcemap: false,
    // The libraries on their own: each small enough to read a warning about, and cached
    // apart from the application code that changes with every build. The editor's
    // CodeMirror is split the same way — it is big and changes even less often. xterm
    // is not here: the terminal dock imports it lazily and gets a chunk of its own.
    rolldownOptions: {
      output: {
        advancedChunks: {
          groups: [
            { name: 'react', test: /node_modules[\\/](react|react-dom|scheduler)[\\/]/ },
            { name: 'markdown', test: /node_modules[\\/](highlight\.js|marked|dompurify)[\\/]/ },
            { name: 'icons', test: /node_modules[\\/]lucide-react[\\/]/ },
            { name: 'editor-view', test: /node_modules[\\/]@codemirror[\\/]view[\\/]/ },
            { name: 'editor-lang', test: /node_modules[\\/](@codemirror[\\/](lang-|legacy-modes)|@lezer)[\\/]/ },
            { name: 'editor-core', test: /node_modules[\\/](@codemirror|codemirror)[\\/]/ },
          ],
        },
      },
    },
  },
});
