import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { clientMessageTypes, contractDir, operations, packageDir, serverEventTypes } from '../src/contract.js';

// Checks the committed contract files against the conformance suite: every route and every
// WebSocket protocol message must have a conformance case or a written reason in uncovered.json.
// Starts no kernel; runs against both kernels as a static black-box check.

const suiteDir = path.join(packageDir, 'test');
const self = path.basename(fileURLToPath(import.meta.url));
const suiteText = readdirSync(suiteDir)
  .filter(f => f.endsWith('.ts') && f !== self)
  .map(f => readFileSync(path.join(suiteDir, f), 'utf8'))
  .join('\n');
const operationKeys = operations.map(o => o.key);
const uncovered = JSON.parse(readFileSync(path.join(contractDir, 'uncovered.json'), 'utf8')) as {
  routes: Record<string, string>;
  successNotReached: Record<string, string>;
  serverEvents: Record<string, string>;
  clientMessages: Record<string, string>;
};

test('every route has a conformance case or a reason in uncovered.json', () => {
  const routeLiteral = (key: string) => suiteText.includes("'" + key + "'");
  const missing = operationKeys.filter(key => !routeLiteral(key) && !(key in uncovered.routes));
  assert.deepEqual(missing, [], 'add a case to packages/kernel-conformance/test or a reason to uncovered.json');
  const stale = Object.keys(uncovered.routes).filter(key => !operationKeys.includes(key) || routeLiteral(key));
  assert.deepEqual(stale, [], 'uncovered.json lists routes that are covered or do not exist');
  for (const [key, reason] of Object.entries({ ...uncovered.routes, ...uncovered.successNotReached })) {
    assert.ok(operationKeys.includes(key), key + ' is not a route');
    assert.ok(reason.trim().length > 20, key + ' needs a written reason');
  }
});

test('every protocol message is observed by the suite or has a reason in uncovered.json', () => {
  const observed = (type: string) => suiteText.includes("waitFor('" + type + "'");
  const sent = (type: string) => suiteText.includes("send({ type: '" + type + "'");
  const missingEvents = serverEventTypes.filter(type => !observed(type) && !(type in uncovered.serverEvents));
  assert.deepEqual(missingEvents, [], 'server events without a case or reason');
  assert.deepEqual(Object.keys(uncovered.serverEvents).filter(type => !serverEventTypes.includes(type) || observed(type)), [], 'stale uncovered server events');
  const missingClient = clientMessageTypes.filter(type => !sent(type) && !(type in uncovered.clientMessages));
  assert.deepEqual(missingClient, [], 'client messages without a case or reason');
  for (const reason of [...Object.values(uncovered.serverEvents), ...Object.values(uncovered.clientMessages)]) assert.ok(reason.trim().length > 20);
});
