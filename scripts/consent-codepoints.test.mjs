import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

const repoRoot = new URL('../', import.meta.url);
const tsConsentPath = fileURLToPath(new URL('packages/shared/src/consent.ts', repoRoot));
const rustConsentPath = fileURLToPath(new URL('crates/kernel/src/consent.rs', repoRoot));

function parseTsRanges(source) {
  const blockMatch = source.match(/const\s+INVISIBLE_COMMAND_RANGES\b[\s\S]*?=\s*\[([\s\S]*?)\];/);
  assert.ok(blockMatch, 'expected INVISIBLE_COMMAND_RANGES array in packages/shared/src/consent.ts');
  const ranges = [];
  for (const match of blockMatch[1].matchAll(/\[\s*0x([0-9a-fA-F]+)\s*,\s*0x([0-9a-fA-F]+)\s*\]/g)) {
    ranges.push([Number.parseInt(match[1], 16), Number.parseInt(match[2], 16)]);
  }
  return ranges;
}

function parseRustRanges(source) {
  const fnMatch = source.match(/pub\s+fn\s+is_hidden_character\s*\([^)]*\)\s*->\s*bool\s*\{([\s\S]*?)\n\}/);
  assert.ok(fnMatch, 'expected is_hidden_character function in crates/kernel/src/consent.rs');
  const matchesMatch = fnMatch[1].match(/matches!\s*\(\s*c\s+as\s+u32\s*,([\s\S]*?)\)/);
  assert.ok(matchesMatch, 'expected matches!(c as u32, ...) inside is_hidden_character');
  const ranges = [];
  for (const match of matchesMatch[1].matchAll(/0x([0-9a-fA-F]+)(?:\s*\.\.=\s*0x([0-9a-fA-F]+))?/g)) {
    const lo = Number.parseInt(match[1], 16);
    const hi = match[2] ? Number.parseInt(match[2], 16) : lo;
    ranges.push([lo, hi]);
  }
  return ranges;
}

// Lone UTF-16 surrogates (U+D800-U+DFFF) can exist in JS strings, so the TS table includes them;
// Rust `char` is a Unicode scalar value and cannot represent surrogates, so the Rust table omits them.
const TS_ONLY_SURROGATE_RANGE = [0xd800, 0xdfff];

test('shared TS and Rust kernel invisible-command code point tables match except for lone surrogates', () => {
  const tsRanges = parseTsRanges(readFileSync(tsConsentPath, 'utf8'));
  const rustRanges = parseRustRanges(readFileSync(rustConsentPath, 'utf8'));

  assert.equal(tsRanges.length, 24, 'expected 24 ranges in packages/shared/src/consent.ts');
  assert.equal(rustRanges.length, 23, 'expected 23 ranges in crates/kernel/src/consent.rs');

  const tsSurrogateEntries = tsRanges.filter(
    ([lo, hi]) => lo === TS_ONLY_SURROGATE_RANGE[0] && hi === TS_ONLY_SURROGATE_RANGE[1],
  );
  assert.equal(tsSurrogateEntries.length, 1, 'expected lone surrogate range [0xD800, 0xDFFF] in TS table');

  const tsWithoutSurrogates = tsRanges.filter(
    ([lo, hi]) => !(lo === TS_ONLY_SURROGATE_RANGE[0] && hi === TS_ONLY_SURROGATE_RANGE[1]),
  );
  assert.deepEqual(tsWithoutSurrogates, rustRanges);
});
