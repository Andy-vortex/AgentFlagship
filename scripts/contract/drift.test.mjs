import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import { createRequire } from 'node:module';
import path from 'node:path';
import test from 'node:test';
import { pathToFileURL } from 'node:url';
import { MILESTONES, checkWorldOperations, compareSharedShapes, findOpaqueOpenApiMembers } from './checks.mts';
import { contractDir, generate, repoRoot } from './generate.mts';
import { gridFile, officeGridText } from './office-grid.mts';

// Guards docs/kernel-contract against drift:
// - ws/*.schema.json vs packages/shared/src/protocol.ts (generated)
// - world-operations.json vs packages/shared/src/world.ts (WORLD_ROUTES / WORLD_ERROR_CODES) and self-consistency
// - openapi.yaml vs packages/shared/src/local-projects.ts (LOCAL_PROJECT_ROUTES / LOCAL_PROJECT_ERROR_CODES)
// - openapi.yaml vs packages/shared/src/org.ts (the served organization routes and codes are among ORG_ROUTES / ORG_ERROR_CODES)
// - openapi.yaml component schemas vs the packages/shared types of the same name (fields, and which are required)
// - frozen openapi.yaml opaque-member check (routes themselves are guarded by crates/kernel/src/server.rs
//   `contract_operation_list_matches_openapi` and packages/kernel-conformance/test/contract-coverage.test.ts)
// - crates/kernel/assets/office-grid.json vs the interface's floor plan (generated)
// - crates/kernel/assets/world-milestones.json vs MILESTONES in packages/shared/src/world.ts

const generated = generate();
const requireFrom = name => createRequire(path.join(repoRoot, 'packages', name, 'package.json'));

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

test('the kernel\'s table of cells furniture may stand on is up to date with the interface\'s floor plan', () => {
  assert.equal(readFileSync(gridFile, 'utf8'), officeGridText(), 'refresh with: node --experimental-strip-types scripts/contract/office-grid.mts --write');
});

test('the kernel\'s milestones are the ones of packages/shared/src/world.ts', () => {
  assert.deepEqual(JSON.parse(readFileSync(path.join(repoRoot, 'crates', 'kernel', 'assets', 'world-milestones.json'), 'utf8')), MILESTONES);
});

test('WebSocket contract schemas have no opaque members', () => {
  assert.deepEqual(generated.opaque, []);
});

test('openapi.yaml has no member whose type gives no information, except the listed ones', () => {
  const text = readFileSync(path.join(contractDir, 'openapi.yaml'), 'utf8');
  assert.deepEqual(findOpaqueOpenApiMembers(text), ['GET /api/workspace/tree 200.changedFiles[]']);
});

test('every openapi.yaml schema has the fields of the packages/shared type of its name, and requires the same ones', () => {
  const text = readFileSync(path.join(contractDir, 'openapi.yaml'), 'utf8');
  const { compared, differences } = compareSharedShapes(text, generated.sharedShapes);
  assert.ok(compared >= 140, 'compared ' + compared + ' schemas; the lookup by name is out of date');
  // `details` is optional in the type and no kernel answer has it.
  assert.deepEqual(differences, ['ApiErrorResponse.details: only in packages/shared']);
});

test('a field missing on either side, or required on one side only, is reported', () => {
  const yaml = 'components: { schemas: { A: { type: object, properties: { x: {}, y: {} }, required: [x] }, B: { enum: [a] }, C: { properties: { z: {} } } } }';
  const same = { A: { fields: ['x', 'y'], required: ['x'] }, B: { fields: ['q'], required: [] } };
  assert.deepEqual(compareSharedShapes(yaml, same), { compared: 1, differences: [] });
  assert.deepEqual(compareSharedShapes(yaml, { A: { fields: ['w', 'x'], required: ['w'] } }), {
    compared: 1,
    differences: ['A.y: only in openapi.yaml', 'A.w: only in packages/shared', 'A.x: required only in openapi.yaml', 'A.w: required only in packages/shared'],
  });
});

test('local-projects.ts lists the routes and error codes openapi.yaml declares', async () => {
  const { LOCAL_PROJECT_ERROR_CODES, LOCAL_PROJECT_ROUTES } = await import(
    pathToFileURL(requireFrom('ui').resolve('@agent-office/shared/local-projects')).href);
  const paths = requireFrom('kernel-conformance')('yaml').parse(readFileSync(path.join(contractDir, 'openapi.yaml'), 'utf8')).paths;
  const declared = Object.entries(paths).filter(([p]) => p.startsWith('/api/local-projects'))
    .flatMap(([p, methods]) => Object.entries(methods).map(([method, op]) => ({ key: method.toUpperCase() + ' ' + p, op })));
  assert.deepEqual(Object.values(LOCAL_PROJECT_ROUTES).map(r => r.method + ' ' + r.path).sort(), declared.map(d => d.key).sort());
  const codes = declared.flatMap(d => Object.values(d.op.responses).flatMap(r => r.content?.['application/json'].schema['x-codes'] ?? []));
  assert.deepEqual([...new Set(codes)].sort(), [...LOCAL_PROJECT_ERROR_CODES].sort());
});

test('openapi.yaml declares only organization routes and error codes org.ts lists', async () => {
  const { ORG_ERROR_CODES, ORG_ROUTES } = await import(pathToFileURL(requireFrom('ui').resolve('@agent-office/shared/org')).href);
  const paths = requireFrom('kernel-conformance')('yaml').parse(readFileSync(path.join(contractDir, 'openapi.yaml'), 'utf8')).paths;
  const declared = Object.entries(paths).filter(([p]) => p.startsWith('/api/org'))
    .flatMap(([p, methods]) => Object.entries(methods).map(([method, op]) => ({ key: method.toUpperCase() + ' ' + p, op })));
  const listed = Object.values(ORG_ROUTES).map(r => r.method + ' ' + r.path);
  assert.deepEqual(declared.map(d => d.key).filter(key => !listed.includes(key)), []);
  for (const route of ['getOrg', 'putOrg', 'getPresets', 'exportOrg', 'checkOrg', 'importOrg', 'switchOffOrg']) {
    assert.ok(declared.some(d => d.key === ORG_ROUTES[route].method + ' ' + ORG_ROUTES[route].path), route);
  }
  const codes = declared.flatMap(d => Object.values(d.op.responses).flatMap(r => r.content?.['application/json'].schema['x-codes'] ?? []));
  assert.ok(codes.length > 0);
  assert.deepEqual(codes.filter(code => !ORG_ERROR_CODES.includes(code)), []);
});

test('openapi.yaml declares exactly the scheduled task routes, error codes and reasons schedule.ts lists', async () => {
  const { SCHEDULE_ERROR_CODES, SCHEDULE_REASON_CODES, SCHEDULE_ROUTES, SCHEDULE_SPEC_ERRORS } = await import(
    pathToFileURL(requireFrom('ui').resolve('@agent-office/shared/schedule')).href);
  const doc = requireFrom('kernel-conformance')('yaml').parse(readFileSync(path.join(contractDir, 'openapi.yaml'), 'utf8'));
  const declared = Object.entries(doc.paths).filter(([p]) => p.includes('/schedules'))
    .flatMap(([p, methods]) => Object.entries(methods).map(([method, op]) => ({ key: method.toUpperCase() + ' ' + p, op })));
  assert.deepEqual(declared.map(d => d.key).sort(), Object.values(SCHEDULE_ROUTES).map(r => r.method + ' ' + r.path).sort());
  const schemas = declared.flatMap(d => Object.values(d.op.responses).map(r => r.content?.['application/json'].schema).filter(s => s?.['x-codes']));
  const codes = new Set(schemas.flatMap(s => s['x-codes']));
  codes.delete('SESSION_NOT_FOUND');
  assert.deepEqual([...codes].sort(), [...SCHEDULE_ERROR_CODES].sort());
  const extra = name => schemas.flatMap(s => s.allOf[1]?.properties[name] ? [s.allOf[1].properties[name].enum] : []);
  assert.ok(extra('reasonCode').length > 0 && extra('specError').length > 0);
  for (const listed of extra('specError')) assert.deepEqual(listed, [...SCHEDULE_SPEC_ERRORS]);
  for (const listed of extra('reasonCode')) assert.deepEqual(listed, [...SCHEDULE_REASON_CODES]);
  assert.deepEqual(doc.components.schemas.ScheduleRunView.properties.reasonCode.anyOf[0].enum, [...SCHEDULE_REASON_CODES]);
});

test('world-operations.json is refused when it disagrees with world.ts or with itself', () => {
  const doc = JSON.parse(readFileSync(path.join(contractDir, 'world-operations.json'), 'utf8'));
  const context = { sharedExports: generated.sharedExports, serverEvents: generated.serverEvents };
  assert.equal(checkWorldOperations(doc, context).length, doc.operations.length);
  const broken = change => {
    const copy = structuredClone(doc);
    change(copy.operations);
    return () => checkWorldOperations(copy, context);
  };
  assert.throws(broken(ops => { ops.pop(); }), /WORLD_ROUTES/);
  assert.throws(broken(ops => { ops.push({ ...ops[0], path: '/api/world/extra' }); }), /WORLD_ROUTES/);
  assert.throws(broken(ops => { ops.push({ ...ops[0] }); }), /duplicate/);
  assert.throws(broken(ops => { ops[0].errors = { '503': ['NOT_A_WORLD_CODE'] }; }), /WORLD_ERROR_CODES/);
  assert.throws(broken(ops => { ops[0].path = '/world'; }), /outside \/api/);
  assert.throws(broken(ops => { ops[3].pathParameters = []; }), /path parameters/);
  assert.throws(broken(ops => { ops[0].responses = { '404': 'WorldSnapshot' }; }), /2xx/);
  assert.throws(broken(ops => { ops[0].errors = { '401': ['WORLD_LEDGER_CORRUPT'] }; }), /error status 401/);
  assert.throws(broken(ops => { ops[0].responses = { '200': 'import("x")' }; }), /type/);
  assert.throws(broken(ops => { ops[0].responses = { '200': 'NoSuchSharedType' }; }), /unknown @agent-office\/shared export NoSuchSharedType/);
  assert.throws(broken(ops => { ops[1].events = ['NO_SUCH_SERVER_EVENT']; }), /unknown event NO_SUCH_SERVER_EVENT/);
  assert.throws(broken(ops => { ops[0].description = ''; }), /description/);
});

test('openapi.yaml declares revision and 409 LAYOUT_CONFLICT on every /api/world/layout write route', () => {
  const doc = requireFrom('kernel-conformance')('yaml').parse(readFileSync(path.join(contractDir, 'openapi.yaml'), 'utf8'));
  const placements = doc.paths['/api/world/layout/placements/{ownedId}'];
  const decor = doc.paths['/api/world/layout/decor/{slot}'];
  assert.equal(placements.put.requestBody.content['application/json'].schema.$ref, '#/components/schemas/PlaceFurnitureRequest');
  assert.equal(decor.put.requestBody.content['application/json'].schema.$ref, '#/components/schemas/ChooseDecorRequest');
  for (const [label, op] of [['DELETE placements', placements.delete], ['DELETE decor', decor.delete]]) {
    const rev = (op.parameters ?? []).find(p => p.name === 'revision' && p.in === 'query');
    assert.ok(rev && rev.required === true, `${label} must declare required query parameter revision in openapi.yaml`);
  }
  for (const [label, op] of [['PUT placements', placements.put], ['DELETE placements', placements.delete], ['PUT decor', decor.put], ['DELETE decor', decor.delete]]) {
    const codes = op.responses?.['409']?.content?.['application/json']?.schema?.['x-codes'] ?? [];
    assert.ok(codes.includes('LAYOUT_CONFLICT'), `${label} must declare 409 LAYOUT_CONFLICT in openapi.yaml`);
  }
});

/** The calls of a Python script that change the layout by hand, each up to its closing bracket, without a revision. */
function layoutWritesWithoutRevision(text) {
  const bare = [];
  for (const m of text.matchAll(/\.call\(\s*(['"])(?:PUT|DELETE)\1\s*,\s*f?(['"])\/api\/world\/layout\//g)) {
    let depth = 0, end = m.index + '.call'.length;
    do {
      if (text[end] === '(') depth++;
      else if (text[end] === ')') depth--;
      end++;
    } while (depth && end < text.length);
    const call = text.slice(m.index, end);
    if (!/[?&]revision=\{|['"]revision['"]\s*:/.test(call)) bare.push(call);
  }
  return bare;
}

test('every script that changes the layout by hand says which revision it saw', () => {
  assert.deepEqual(layoutWritesWithoutRevision(`
    w.call('PUT', f"/api/world/layout/decor/{i['slot']}", {'ownedId': b['id']})
    w.call('DELETE', '/api/world/layout/decor/wall')
    w.call('PUT', f'/api/world/layout/decor/{s}', {'ownedId': b(1), 'revision': now()})
    w.call('DELETE', f'/api/world/layout/decor/wall?revision={now()}')`).length, 2, 'the check itself');
  const dir = path.join(repoRoot, 'scripts');
  const scripts = readdirSync(dir).filter(f => f.endsWith('.py'));
  const writing = scripts.filter(f => /\.call\(\s*['"](?:PUT|DELETE)['"]\s*,\s*f?['"]\/api\/world\/layout\//.test(readFileSync(path.join(dir, f), 'utf8')));
  assert.ok(writing.includes('ui-screenshots.py') && writing.includes('world_arrange_checks.py'), 'the scripts that do are found');
  assert.deepEqual(scripts.flatMap(f => layoutWritesWithoutRevision(readFileSync(path.join(dir, f), 'utf8')).map(call => `${f}: ${call}`)), []);
});

test('process.md and desktop launcher agree with instance_lock.rs on single-kernel instance lock exit code and refusal phrase', () => {
  const rust = readFileSync(path.join(repoRoot, 'crates', 'kernel', 'src', 'instance_lock.rs'), 'utf8');
  const processDoc = readFileSync(path.join(contractDir, 'process.md'), 'utf8');
  const desktopLaunch = readFileSync(path.join(repoRoot, 'packages', 'desktop', 'src', 'kernel-launch.ts'), 'utf8');
  const codeMatch = rust.match(/pub const EXIT_ALREADY_RUNNING:\s*i32\s*=\s*(\d+);/);
  const prefixMatch = rust.match(/pub const ALREADY_RUNNING_PREFIX:\s*&str\s*=\s*"([^"]+)";/);
  const desktopCodeMatch = desktopLaunch.match(/export const KERNEL_EXIT_ALREADY_RUNNING\s*=\s*(\d+);/);
  assert.ok(codeMatch, 'EXIT_ALREADY_RUNNING constant must exist in instance_lock.rs');
  assert.ok(prefixMatch, 'ALREADY_RUNNING_PREFIX constant must exist in instance_lock.rs');
  assert.ok(desktopCodeMatch, 'KERNEL_EXIT_ALREADY_RUNNING constant must exist in packages/desktop/src/kernel-launch.ts');
  assert.equal(
    desktopCodeMatch[1],
    codeMatch[1],
    `desktop KERNEL_EXIT_ALREADY_RUNNING (${desktopCodeMatch[1]}) must equal Rust EXIT_ALREADY_RUNNING (${codeMatch[1]})`,
  );
  assert.ok(processDoc.includes(`EXIT_ALREADY_RUNNING\` = **${codeMatch[1]}**`), `process.md must document EXIT_ALREADY_RUNNING = ${codeMatch[1]}`);
  assert.ok(processDoc.includes(prefixMatch[1]), `process.md must document refusal phrase: ${prefixMatch[1]}`);
});
