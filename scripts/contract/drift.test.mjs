import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import { contractDir, generate } from './generate.mts';

// Guards docs/kernel-contract/ws/*.schema.json against drift from packages/shared/src/protocol.ts.
// HTTP openapi.yaml is hand-maintained since D1 and guarded by crates/kernel/src/server.rs
// (contract_operation_list_matches_openapi) plus packages/kernel-conformance/test/contract-coverage.test.ts.

const generated = generate();

test('WebSocket contract schemas are up to date with packages/shared/src/protocol.ts', () => {
  const stale = Object.entries(generated.files)
    .filter(([name, text]) => {
      try {
        return readFileSync(path.join(contractDir, name), 'utf8') !== text;
      } catch {
        return true;
      }
    })
    .map(([name]) => name);
  assert.deepEqual(stale, [], 'refresh with: node --experimental-strip-types scripts/contract/generate.mts --write');
});

test('WebSocket contract schemas have no opaque members', () => {
  assert.deepEqual(generated.opaque, []);
});
