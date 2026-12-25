import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { defineConfig } from 'vite';

const __dirname = path.dirname(fileURLToPath(import.meta.url));

export default defineConfig({
  base: './',
  resolve: {
    alias: {
      '@ddea/scope': path.resolve(__dirname, '../scope/src/index.ts'),
      '@ddea/canvas': path.resolve(__dirname, '../canvas/src/index.ts'),
      '@ddea/pcb': path.resolve(__dirname, '../pcb/src/index.ts'),
    },
  },
  build: {
    outDir: 'dist',
    emptyOutDir: true,
    sourcemap: true,
  },
  server: {
    port: 5173,
    strictPort: true,
  },
});
