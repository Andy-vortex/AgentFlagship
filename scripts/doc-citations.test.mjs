import assert from 'node:assert/strict';
import { existsSync, readFileSync, statSync } from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';

const REPO_ROOT = path.resolve(import.meta.dirname, '..');
const DOC_PATH = 'docs/kernel-contract/open-questions.md';

const REPO_PREFIX = '(?:crates|packages|scripts|docs|\\.github)\\/';
const PATH_IN_BACKTICKS = new RegExp('`(' + REPO_PREFIX + '[^`\\s]+)`', 'g');
// Matches unnumbered symbol/route citations of the form: `symbol` (`repo/path.ext`) or `symbol` (`repo/path.ext`, ...).
// Spaces inside backticks (e.g. `400 INVALID_CUSTOM_AGENT`) are status/prose phrases rather than single symbols.
const SYMBOL_AND_PATH = new RegExp(
  '`([^`\\s\\n]+)`\\s*\\(`(' + REPO_PREFIX + '[^`:\\s)]+)`(?:\\s*[,)])',
  'g',
);
// Prose that explicitly states a symbol is absent in the cited file (e.g. "has no `shown` (`.../tick.rs`)").
const NEGATED_BEFORE = /\b(?:no|without)\s+$/i;

const fileCache = new Map();

function readRepoFile(relPath) {
  if (!fileCache.has(relPath)) {
    const fullPath = path.join(REPO_ROOT, relPath);
    const text = readFileSync(fullPath, 'utf8');
    const lines = text.replace(/\r?\n$/, '').split(/\r?\n/).length;
    fileCache.set(relPath, { text, lines });
  }
  return fileCache.get(relPath);
}

/**
 * Checks every repository path, line-number bound, and unnumbered symbol citation
 * in a markdown document. Returns issues and counts for diagnostics.
 */
export function checkDocCitations(docText, docLabel = DOC_PATH) {
  const issues = [];
  let pathCount = 0;
  let lineRefCount = 0;
  let symbolRefCount = 0;

  for (const match of docText.matchAll(PATH_IN_BACKTICKS)) {
    const raw = match[1];
    const colonIdx = raw.indexOf(':');
    const relPath = colonIdx === -1 ? raw : raw.slice(0, colonIdx);
    const lineSpec = colonIdx === -1 ? null : raw.slice(colonIdx + 1);
    const fullPath = path.join(REPO_ROOT, relPath);
    pathCount += 1;

    if (!existsSync(fullPath)) {
      issues.push(`${docLabel}: missing path \`${raw}\` (${relPath} does not exist)`);
      continue;
    }

    if (lineSpec !== null) {
      lineRefCount += 1;
      if (!statSync(fullPath).isFile()) {
        issues.push(`${docLabel}: line reference \`${raw}\` points to a non-file`);
        continue;
      }
      const nums = lineSpec.match(/\d+/g);
      if (!nums || nums.length === 0) {
        issues.push(`${docLabel}: malformed line reference \`${raw}\``);
        continue;
      }
      const { lines } = readRepoFile(relPath);
      for (const n of nums) {
        const num = Number(n);
        if (num < 1 || num > lines) {
          issues.push(`${docLabel}: line ${num} in \`${raw}\` exceeds ${relPath} (${lines} lines)`);
        }
      }
    }
  }

  for (const match of docText.matchAll(SYMBOL_AND_PATH)) {
    const before = docText.slice(Math.max(0, match.index - 16), match.index);
    if (NEGATED_BEFORE.test(before)) continue;

    const symbol = match[1];
    const relPath = match[2];
    const fullPath = path.join(REPO_ROOT, relPath);
    symbolRefCount += 1;

    if (!existsSync(fullPath) || !statSync(fullPath).isFile()) {
      issues.push(`${docLabel}: symbol \`${symbol}\` cites non-file \`${relPath}\``);
      continue;
    }
    const { text } = readRepoFile(relPath);
    if (!text.includes(symbol)) {
      issues.push(`${docLabel}: symbol \`${symbol}\` not found verbatim in \`${relPath}\``);
    }
  }

  return { issues, pathCount, lineRefCount, symbolRefCount };
}

test('docs/kernel-contract/open-questions.md citations resolve to real files, valid lines, and verbatim symbols', () => {
  const docText = readFileSync(path.join(REPO_ROOT, DOC_PATH), 'utf8');
  const { issues, pathCount, lineRefCount, symbolRefCount } = checkDocCitations(docText, DOC_PATH);
  assert.ok(pathCount >= 30, `expected at least 30 repo paths, got ${pathCount}`);
  assert.ok(lineRefCount >= 5, `expected legacy line-numbered refs, got ${lineRefCount}`);
  assert.ok(symbolRefCount >= 20, `expected at least 20 symbol refs, got ${symbolRefCount}`);
  assert.deepEqual(issues, []);
});

test('checkDocCitations catches broken symbols, missing paths, and out-of-range line numbers', () => {
  const badSymbol = checkDocCitations('`approve_plam` (`crates/kernel/src/run_routes.rs`)', 'test.md');
  assert.equal(badSymbol.issues.length, 1);
  assert.match(badSymbol.issues[0], /not found verbatim/);

  const badPath = checkDocCitations('`crates/kernel/src/does_not_exist.rs`', 'test.md');
  assert.equal(badPath.issues.length, 1);
  assert.match(badPath.issues[0], /missing path/);

  const badLine = checkDocCitations('`crates/kernel/src/run_routes.rs:999999`', 'test.md');
  assert.equal(badLine.issues.length, 1);
  assert.match(badLine.issues[0], /exceeds/);
});
