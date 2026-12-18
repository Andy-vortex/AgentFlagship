import test from 'node:test';
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { readFileSync, readdirSync } from 'node:fs';
import { join, relative } from 'node:path';
import { fileURLToPath } from 'node:url';

const src = fileURLToPath(new URL('../src/', import.meta.url));
const databaseTs = join(src, 'db', 'database.ts');

// Desktop packaging loads database.ts with plain type stripping (and transpiles it as a single
// file), where a relative `.js` specifier cannot resolve to its `.ts` source.
test('database.ts loads without a bundler and imports node built-ins only', () => {
  const imports = [...readFileSync(databaseTs, 'utf8').matchAll(/^\s*(?:import|export)\b[^;]*?\bfrom\s+['"]([^'"]+)['"]/gm)].map(m => m[1]);
  assert.ok(imports.length > 0);
  assert.deepEqual(imports.filter(name => !name.startsWith('node:')), []);
  const out = execFileSync(process.execPath, ['--experimental-strip-types', '--no-warnings', '--input-type=module', '-e',
    `const m = await import(${JSON.stringify(new URL('../src/db/database.ts', import.meta.url).href)}); console.log(typeof m.initDatabase);`],
  { encoding: 'utf8', env: { ...process.env, NODE_OPTIONS: '' } });
  assert.equal(out.trim(), 'function');
});

function sources(dir: string): string[] {
  return readdirSync(dir, { withFileTypes: true }).flatMap(entry =>
    entry.isDirectory() ? sources(join(dir, entry.name)) : entry.name.endsWith('.ts') ? [join(dir, entry.name)] : []);
}

test('kernel code opens the database only through openKernelDatabase', () => {
  const callers = sources(src)
    .filter(file => /\binitDatabase\s*\(/.test(readFileSync(file, 'utf8')))
    .map(file => relative(src, file).split('\\').join('/'))
    .sort();
  assert.deepEqual(callers, ['db/database.ts', 'db/kernel-database.ts']);
});
