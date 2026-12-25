import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { defineConfig } from 'vitest/config';

const __dirname = path.dirname(fileURLToPath(import.meta.url));

export default defineConfig({
  resolve: {
    alias: {
      '@ddea/scope': path.resolve(__dirname, '../scope/src/index.ts'),
      '@ddea/canvas': path.resolve(__dirname, '../canvas/src/index.ts'),
      '@ddea/pcb': path.resolve(__dirname, '../pcb/src/index.ts'),
    },
  },
  test: {
    include: ['tests/**/*.test.ts', 'tests/**/*.test.tsx'],
    environment: 'node',
  },
});
