import assert from 'node:assert/strict';
import { readdirSync, readFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { it } from 'node:test';
import { packageDir } from '../src/contract.js';

// The suite must judge a kernel only from the outside, so it can run against an implementation in
// another language. It may not import the TypeScript kernel or the shared protocol package.
const FORBIDDEN = /(?:from\s+|import\s*\(\s*|require\s*\(\s*)['"]([^'"]*(?:packages\/(?:kernel|shared)\/|@agent-office\/(?!kernel-conformance)|\.\.\/\.\.\/(?:kernel|shared)\/)[^'"]*)['"]/g;

function sources(dir: string): string[] {
  return readdirSync(dir, { withFileTypes: true }).flatMap(entry => {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) return entry.name === 'node_modules' ? [] : sources(full);
    return /\.(?:ts|mts|cts|js|mjs|cjs)$/.test(entry.name) ? [full] : [];
  });
}

it('no file of the suite imports kernel or shared source', () => {
  const offenders: string[] = [];
  const self = fileURLToPath(import.meta.url);
  for (const file of sources(packageDir).filter(f => f !== self)) {
    for (const match of readFileSync(file, 'utf8').matchAll(FORBIDDEN)) offenders.push(path.relative(packageDir, file) + ': ' + match[1]);
  }
  assert.deepEqual(offenders, []);
});

it('the import check itself catches the forms it is meant to catch', () => {
  const samples = [
    "import { x } from '../../kernel/src/server.js';",
    "import { y } from '@agent-office/shared';",
    "const z = await import('/repo/packages/kernel/src/index.ts');",
    "const w = require('../../shared/src/protocol');",
  ];
  for (const sample of samples) assert.ok([...sample.matchAll(FORBIDDEN)].length === 1, sample);
  assert.equal([..."import { a } from './contract.js';".matchAll(FORBIDDEN)].length, 0);
});
