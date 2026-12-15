import { defineConfig } from 'vitest/config';
import { svelte } from '@sveltejs/vite-plugin-svelte';

// https://v2.tauri.app/start/frontend/vite/
const env = (
  globalThis as { process?: { env?: Record<string, string | undefined> } }
).process?.env;
const host = env?.TAURI_DEV_HOST;

export default defineConfig({
  plugins: [svelte()],
  // tests need Svelte's client build: its server build never ticks a Spring
  ssr: env?.VITEST ? { resolve: { conditions: ['browser'] } } : undefined,
  test: {
    include: ['tests/island/**/*.test.ts', 'tests/motion-contracts/**/*.test.ts', 'tests/layout/**/*.test.ts', 'tests/registry/**/*.test.ts', 'tests/safe-mode/**/*.test.ts'],
    setupFiles: ['tests/motion-contracts/helpers/setup.ts'],
    // inlined so the `browser` condition above also reaches esm-env inside Svelte
    server: { deps: { inline: ['svelte', 'esm-env'] } },
    restoreMocks: true,
    unstubGlobals: true
  },
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
    host: host || false,
    hmr: host
      ? {
          protocol: 'ws',
          host,
          port: 1421
        }
      : undefined,
    watch: {
      ignored: ['**/src-tauri/**']
    }
  },
  build: {
    outDir: 'dist',
    emptyOutDir: true,
    target: 'es2022'
  }
});
