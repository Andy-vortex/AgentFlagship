import assert from 'node:assert/strict';
import { test } from 'node:test';
import { readdirSync, readFileSync } from 'node:fs';
import path from 'node:path';

const repoRoot = path.resolve(import.meta.dirname, '..');
const ORCA_HEADER_PATTERN = /^\/\/\s*改编自\s+Orca（https:\/\/github\.com\/stablyai\/orca）/m;
const SKIP_DIRS = new Set(['node_modules', 'dist', 'vendor']);

function collectFiles(dir, out = []) {
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    if (SKIP_DIRS.has(entry.name)) continue;
    const fullPath = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      collectFiles(fullPath, out);
    } else if (entry.isFile()) {
      out.push(fullPath);
    }
  }
  return out;
}

function findOrcaAdaptedFiles() {
  const roots = [
    path.join(repoRoot, 'packages', 'ui', 'src'),
    path.join(repoRoot, 'packages', 'shared', 'src'),
    path.join(repoRoot, 'crates', 'kernel', 'src'),
    path.join(repoRoot, 'scripts'),
  ];
  const matched = [];
  for (const dir of roots) {
    for (const file of collectFiles(dir)) {
      const head = readFileSync(file, 'utf8').split(/\r?\n/, 10).join('\n');
      if (ORCA_HEADER_PATTERN.test(head)) {
        matched.push(path.relative(repoRoot, file).replaceAll('\\', '/'));
      }
    }
  }
  return matched.sort();
}

function readOrcaNoticeSection() {
  const text = readFileSync(path.join(repoRoot, 'THIRD-PARTY-NOTICES.md'), 'utf8');
  const heading = '## 7. 借用自 Orca 的源码';
  const start = text.indexOf(heading);
  assert.ok(start !== -1, `THIRD-PARTY-NOTICES.md missing section "${heading}"`);
  const rest = text.slice(start + heading.length);
  const nextHeading = rest.search(/\r?\n## /);
  return nextHeading === -1 ? rest : rest.slice(0, nextHeading);
}

test('THIRD-PARTY-NOTICES.md Orca section matches adapted source file headers and includes MIT notice', () => {
  const section = readOrcaNoticeSection();

  const listed = [];
  for (const line of section.split(/\r?\n/)) {
    const row = line.match(/^\|\s*`([^`]+)`\s*\|/);
    if (row) listed.push(row[1]);
  }
  listed.sort();

  const headerFiles = findOrcaAdaptedFiles();
  assert.ok(headerFiles.length > 0, 'expected at least one file with Orca adaptation header');
  assert.deepEqual(
    headerFiles,
    listed,
    'Orca-adapted file headers under packages/ui/src, packages/shared/src, crates/kernel/src and scripts must match THIRD-PARTY-NOTICES.md section 7',
  );

  assert.ok(
    section.includes('Copyright (c) 2026 Lovecast Inc.'),
    'THIRD-PARTY-NOTICES.md Orca section must include Orca copyright line',
  );
  assert.ok(
    section.includes('Permission is hereby granted, free of charge'),
    'THIRD-PARTY-NOTICES.md Orca section must include MIT license text',
  );
});
