// Builds the page that scripts/verify-office3d-outline.py measures people with (packages/ui/test/fixtures/outlinePage.ts), with the
// Vite of the interface and from the sources of this tree:
//
//   node scripts/outline-page.mjs OUT      writes OUT/outline.js
import { createRequire } from 'node:module';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const ui = fileURLToPath(new URL('../packages/ui/', import.meta.url));
const out = process.argv[2];
if (!out) throw new Error('usage: node scripts/outline-page.mjs OUT');
const { build } = await import(pathToFileURL(path.join(path.dirname(createRequire(path.join(ui, 'package.json')).resolve('vite/package.json')), 'dist/node/index.js')).href);
await build({
  root: ui, configFile: false, publicDir: false, logLevel: 'warn', esbuild: { jsx: 'automatic' },
  css: { postcss: { plugins: [] } },
  define: { 'process.env.NODE_ENV': '"production"' },
  build: {
    outDir: path.resolve(out), emptyOutDir: false, minify: false, chunkSizeWarningLimit: 1e5,
    lib: { entry: path.join(ui, 'test/fixtures/outlinePage.ts'), formats: ['es'], fileName: () => 'outline.js' },
    rollupOptions: { output: { inlineDynamicImports: true } },
  },
});
