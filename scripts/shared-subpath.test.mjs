import assert from 'node:assert/strict';
import { existsSync, readdirSync, readFileSync } from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const selfRel = path.relative(repoRoot, fileURLToPath(import.meta.url)).replace(/\\/g, '/');

const SCAN_ROOTS = [
  'packages/ui',
  'packages/desktop',
  'packages/kernel',
  'packages/kernel-conformance',
  'scripts',
];

const IGNORED_DIRS = new Set(['node_modules', 'dist', 'build', 'bundle', 'release']);
const SOURCE_EXT = /\.(?:ts|tsx|mts|cts|js|mjs|cjs)$/;

// Matches relative or repo-root path imports that bypass `@agent-office/shared` exports
// and reach directly into `packages/shared/src/`.
const FORBIDDEN_SHARED_SRC_IMPORT =
  /(?:(?:from|import)\s+|(?:import|require)\s*\(\s*)['"]([^'"]*(?:\.\.(?:\/[^'"]*)?\/shared\/src(?:\/[^'"]*)?|packages\/shared\/src(?:\/[^'"]*)?)[^'"]*)['"]/g;

// Explicit allowlist with reasons. Any new exception must be documented here.
const ALLOWLIST = new Map([
  [
    'packages/kernel-conformance/test/independence.test.ts',
    'Contains a string-literal sample (`require(\'../../shared/src/protocol\')`) to self-test its own forbidden-import regex; not an actual import.',
  ],
  [
    'scripts/contract/generate.mts',
    'The contract generator is a root-level script, not a workspace package: the root has no dependency on @agent-office/shared, so the package name does not resolve from there. It reads the route and error-code tables straight from the source.',
  ],
  [
    selfRel,
    'Contains string-literal samples to self-test the forbidden-import regex.',
  ],
]);

function collectFiles(absDir) {
  if (!existsSync(absDir)) return [];
  const results = [];
  for (const entry of readdirSync(absDir, { withFileTypes: true })) {
    if (entry.isDirectory()) {
      if (IGNORED_DIRS.has(entry.name)) continue;
      results.push(...collectFiles(path.join(absDir, entry.name)));
    } else if (SOURCE_EXT.test(entry.name)) {
      results.push(path.join(absDir, entry.name));
    }
  }
  return results;
}

function findViolations(text) {
  const hits = [];
  const lines = text.split('\n');
  lines.forEach((line, index) => {
    for (const match of line.matchAll(FORBIDDEN_SHARED_SRC_IMPORT)) {
      hits.push({ line: index + 1, specifier: match[1] });
    }
  });
  return hits;
}

test('shared subpath: no cross-package relative imports into packages/shared/src/', () => {
  const offenders = [];
  for (const relRoot of SCAN_ROOTS) {
    for (const absFile of collectFiles(path.join(repoRoot, relRoot))) {
      const rel = path.relative(repoRoot, absFile).replace(/\\/g, '/');
      if (ALLOWLIST.has(rel)) continue;
      const text = readFileSync(absFile, 'utf8');
      for (const hit of findViolations(text)) {
        offenders.push(`${rel}:${hit.line} -> ${hit.specifier}`);
      }
    }
  }
  assert.deepEqual(
    offenders,
    [],
    'Import from `@agent-office/shared` or a declared subpath (e.g. `@agent-office/shared/world`, `@agent-office/shared/protocol`) instead of relative paths into packages/shared/src/:\n' +
      offenders.join('\n'),
  );
});

test('shared subpath: regex catches relative shared/src imports and allows package subpaths', () => {
  const badSamples = [
    "import { WORLD_ROUTES } from '../../../shared/src/world.ts';",
    "import * as shared from '../../shared/src/world.ts';",
    "import { TIMELINE_SIZE } from '../../../shared/src/protocol.ts';",
    "const mod = await import('../../../shared/src/world.ts');",
    "const w = require('../../shared/src/protocol');",
    "import 'packages/shared/src/world.ts';",
  ];
  for (const sample of badSamples) {
    assert.equal(findViolations(sample).length, 1, `should flag: ${sample}`);
  }

  const goodSamples = [
    "import { WORLD_ROUTES } from '@agent-office/shared/world';",
    "import { TIMELINE_SIZE } from '@agent-office/shared/protocol';",
    "import type { AgentInfo } from '@agent-office/shared';",
    "import { useSharedSecondClock } from '../utils/useSharedClock';",
  ];
  for (const sample of goodSamples) {
    assert.equal(findViolations(sample).length, 0, `should allow: ${sample}`);
  }
});

test('shared subpath: packages/shared/package.json exports resolve to existing files', () => {
  const pkgPath = path.join(repoRoot, 'packages', 'shared', 'package.json');
  const pkg = JSON.parse(readFileSync(pkgPath, 'utf8'));
  assert.ok(pkg.exports && typeof pkg.exports === 'object', 'exports field must exist');
  for (const subpath of ['.', './world', './protocol']) {
    const entry = pkg.exports[subpath];
    assert.ok(entry && typeof entry === 'object', `missing export entry for ${subpath}`);
    for (const cond of ['types', 'import', 'default']) {
      assert.equal(typeof entry[cond], 'string', `missing ${cond} condition for ${subpath}`);
      const target = path.join(repoRoot, 'packages', 'shared', entry[cond]);
      assert.ok(existsSync(target), `export target for ${subpath} (${cond}) does not exist: ${entry[cond]}`);
    }
  }
});
