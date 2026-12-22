import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import type { Plugin } from 'vite';
import { defineConfig } from 'vitest/config';

const web = fileURLToPath(new URL('../../../web/', import.meta.url));

// Ship the licenses of the bundled font and mascot artwork beside the build.
const licenses = (): Plugin => ({
  name: 'hard-pause-licenses',
  apply: 'build',
  generateBundle() {
    for (const [source, target] of [
      ['fonts/Recursive-OFL.txt', 'Recursive-OFL.txt'],
      ['mascot/LICENSE.txt', 'mascot-LICENSE.txt'],
      ['mascot/NOTICE.txt', 'mascot-NOTICE.txt'],
    ]) {
      this.emitFile({
        type: 'asset',
        fileName: `licenses/${target}`,
        source: readFileSync(web + source),
      });
    }
  },
});

export default defineConfig({
  resolve: {
    alias: {
      '@mascot': web + 'mascot',
      '@fonts': web + 'fonts',
    },
  },
  server: { fs: { allow: ['.', web] } },
  build: { target: 'es2022' },
  plugins: [licenses()],
  test: { include: ['src/**/*.test.ts'] },
});
