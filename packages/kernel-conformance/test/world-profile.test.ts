import assert from 'node:assert/strict';
import { mkdirSync, readFileSync } from 'node:fs';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { describe, it, type TestContext } from 'node:test';
import { repoRoot } from '../src/contract.js';
import { startKernel, type EventSocket, type Kernel } from '../src/kernel.js';

// World and member profiles (stage 2), against docs/kernel-contract/world-operations.json
// (GET /api/world, PATCH /api/world/profile, PATCH /api/world/members/{agentId}), the events
// WORLD_PROFILE_UPDATED and MEMBER_PROFILE_UPDATED in ws/server-events.schema.json and the comments
// of packages/shared/src/world.ts (text is stored trimmed, limits count characters after trimming,
// `revision`). Every response is checked against openapi.yaml by kernel.api(), so every error
// status and code a case meets must be one the contract declares for the route.
// The session title rule (PATCH /api/sessions/{id}) is in sessions.test.ts, not here.
//
// The world routes exist in the Rust kernel only; a kernel that has them is announced by listing
// `world` in AO_KERNEL_FEATURES, otherwise the file is skipped.
const features = (process.env.AO_KERNEL_FEATURES ?? '').split(',').map(f => f.trim());
const skip = features.includes('world') ? false : 'AO_KERNEL_FEATURES does not list world';

const TONE_PRESETS = ['default', 'warm', 'concise', 'humorous', 'formal', 'calm', 'energetic'];
/** A member every kernel under test has: the suite puts a stub `codex` first on PATH. */
const MEMBER = 'codex';
/** Characters the text rules refuse inside a name: control (Cc), bidi controls, zero-width. */
const FORBIDDEN = {
  'NUL': '\u0000', 'BEL': '\u0007', 'TAB': '\t', 'LF': '\n', 'CR': '\r', 'ESC': '\u001b', 'DEL': '\u007f', 'NEL (C1)': '\u0085',
  'LRE U+202A': '\u202a', 'RLO U+202E': '\u202e', 'LRI U+2066': '\u2066', 'PDI U+2069': '\u2069',
  'ZWSP U+200B': '\u200b', 'ZWJ U+200D': '\u200d', 'RLM U+200F': '\u200f', 'BOM U+FEFF': '\ufeff',
};
/** One character outside the Basic Multilingual Plane: one character, two UTF-16 code units. */
const ASTRAL = '😀';

interface World { kernel: Kernel; events: EventSocket<any> }

async function open(t: TestContext): Promise<World> {
  const kernel = await startKernel(t);
  return { kernel, events: await kernel.ws<any>() };
}

/** GET /api/world, members ordered by agentId (the contract gives the list no order). */
async function snapshot(kernel: Kernel): Promise<any> {
  const got = await kernel.api<any>('GET /api/world');
  assert.equal(got.status, 200, JSON.stringify(got.body));
  got.body.members.sort((a: { agentId: string }, b: { agentId: string }) => (a.agentId < b.agentId ? -1 : a.agentId > b.agentId ? 1 : 0));
  return got.body;
}

const renameWorld = (kernel: Kernel, body: unknown) => kernel.api<any>('PATCH /api/world/profile', { body });
const patchMember = (kernel: Kernel, agentId: string, body: unknown) => kernel.api<any>('PATCH /api/world/members/{agentId}', { params: { agentId }, body });

function memberOf(snap: any, agentId: string): any {
  return (snap.members as Array<{ agentId: string }>).find(m => m.agentId === agentId);
}

const FENCE = '栅栏';
let fenceCounter = 0;
/**
 * Makes sure every event the requests so far caused has arrived: renames the world once more and
 * waits for that event. Events of one socket arrive in order, so the earlier ones are in
 * events.events before it. Returns the index of the fence's own event. No fixed wait.
 */
async function fence(w: World): Promise<number> {
  const name = FENCE + ++fenceCounter;
  const done = await renameWorld(w.kernel, { displayName: name });
  assert.equal(done.status, 200, JSON.stringify(done.body));
  const event = await w.events.waitFor('WORLD_PROFILE_UPDATED', e => e.world.displayName === name);
  return w.events.events.indexOf(event);
}

const WORLD_EVENTS = ['WORLD_PROFILE_UPDATED', 'MEMBER_PROFILE_UPDATED'];

/** World events after index `from` and before the fence that `fence()` puts after them. */
async function worldEventsSince(w: World, from: number): Promise<any[]> {
  const end = await fence(w);
  return w.events.events.slice(from, end).filter(e => WORLD_EVENTS.includes(e.type));
}

/** A refused request: the status and code, nothing changed (snapshot equal), no event. */
async function refused(w: World, request: () => Promise<{ status: number; body: any }>, status: number, code: string, label: string): Promise<void> {
  const before = await snapshot(w.kernel);
  const mark = w.events.events.length;
  const answer = await request();
  assert.equal(answer.status, status, `${label}: ${JSON.stringify(answer.body)}`);
  assert.equal(answer.body.code, code, label);
  assert.equal(typeof answer.body.error, 'string', label);
  assert.deepEqual(await snapshot(w.kernel), before, `${label}: nothing changed`);
  assert.deepEqual(await worldEventsSince(w, mark), [], `${label}: no event`);
}

/**
 * A change that succeeds: 200, then exactly one event of `type` for it, carrying what the response
 * says, and the snapshot agrees. Returns the new WorldProfile or WorldMemberProfile.
 */
async function changed(w: World, request: () => Promise<{ status: number; body: any }>, type: 'WORLD_PROFILE_UPDATED' | 'MEMBER_PROFILE_UPDATED', label: string): Promise<any> {
  const mark = w.events.events.length;
  const answer = await request();
  assert.equal(answer.status, 200, `${label}: ${JSON.stringify(answer.body)}`);
  const key = type === 'WORLD_PROFILE_UPDATED' ? 'world' : 'member';
  const value = answer.body[key];
  // This change's own event first (it may follow the response), then the fence: anything else it
  // sent is before the fence.
  await w.events.waitFor(type, e => JSON.stringify(e[key]) === JSON.stringify(value));
  const events = await worldEventsSince(w, mark);
  assert.equal(events.length, 1, `${label}: exactly one world event, got ${JSON.stringify(events)}`);
  assert.equal(events[0].type, type, label);
  assert.deepEqual(events[0][key], value, `${label}: the event carries what the response says`);
  const snap = await snapshot(w.kernel);
  if (key === 'member') assert.deepEqual(memberOf(snap, value.agentId), value, `${label}: the snapshot agrees`);
  else assert.equal(snap.world.economyStartedAt, value.economyStartedAt);
  return value;
}

/** A request that changes nothing: 200, the same value (revision included) as before, no event. */
async function unchanged(w: World, request: () => Promise<{ status: number; body: any }>, before: any, label: string): Promise<void> {
  const mark = w.events.events.length;
  const answer = await request();
  assert.equal(answer.status, 200, `${label}: ${JSON.stringify(answer.body)}`);
  assert.deepEqual(answer.body.world ?? answer.body.member, before, `${label}: revision and value unchanged`);
  assert.deepEqual(await worldEventsSince(w, mark), [], `${label}: no event`);
}

/** Characters as the contract counts them (code points). */
const chars = (text: string) => [...text].length;

/**
 * A database of version 4 (the schema of release 1.2.0, packages/desktop/test/history-v1.2.0.sql)
 * with one session, put where the kernel looks for its data before it starts.
 */
function seedVersion4(home: string, workspace: string): void {
  mkdirSync(path.join(home, '.agenthub'), { recursive: true });
  const db = new DatabaseSync(path.join(home, '.agenthub', 'history.db'));
  try {
    db.exec(readFileSync(path.join(repoRoot, 'packages', 'desktop', 'test', 'history-v1.2.0.sql'), 'utf8'));
    db.prepare(`INSERT INTO sessions (id, title, workspace_path, supervisor_agent_id, created_at, updated_at) VALUES ('old', '旧版会话', ?, 'claude', 1, 1)`).run(workspace);
  } finally { db.close(); }
}

describe('world profile', { skip }, () => {
  it('GET /api/world on a new database: the contract shape, every current member with a default profile, empty balances and inventory', async t => {
    const startedBefore = Date.now();
    const { kernel } = await open(t);
    const snap = await snapshot(kernel);
    const world = snap.world;
    assert.ok(chars(world.displayName) >= 1 && chars(world.displayName) <= 24, 'a default world name within the limit');
    assert.equal(world.displayName, world.displayName.trim(), 'stored trimmed');
    assert.ok(Number.isInteger(world.revision) && world.revision >= 0, 'revision is a whole number');
    assert.ok(Number.isInteger(world.updatedAt) && Number.isInteger(world.economyStartedAt));
    assert.ok(world.economyStartedAt >= startedBefore - 1000 && world.economyStartedAt <= Date.now(), 'payroll starts when the database was created');
    const agents = await kernel.api<any>('GET /api/agents');
    assert.equal(agents.status, 200);
    const ids = (agents.body.agents as Array<{ id: string }>).map(a => a.id).sort();
    assert.ok(ids.includes(MEMBER));
    assert.deepEqual((snap.members as Array<{ agentId: string }>).map(m => m.agentId).sort(), ids, 'every current member, nobody else');
    for (const member of snap.members) {
      assert.deepEqual(member, {
        agentId: member.agentId, displayName: null, characterKey: null, tonePreset: 'default', toneText: '', catchphrase: '',
        equipment: {}, revision: 0, updatedAt: null, known: true,
      }, member.agentId);
    }
    assert.deepEqual(snap.balances, { treasury: 0, members: {} });
    assert.deepEqual(snap.inventory, []);
    assert.equal(snap.ledgerHead, 0);
    assert.ok(snap.catalogVersion.length > 0);
  });

  it('PATCH /api/world/profile renames the world: revision up by one, one WORLD_PROFILE_UPDATED equal to the answer, the snapshot agrees', async t => {
    const w = await open(t);
    const before = (await snapshot(w.kernel)).world;
    const world = await changed(w, () => renameWorld(w.kernel, { displayName: '星光工作室' }), 'WORLD_PROFILE_UPDATED', 'rename');
    assert.equal(world.displayName, '星光工作室');
    assert.equal(world.revision, before.revision + 1);
    assert.ok(world.updatedAt >= before.updatedAt);
    assert.equal(world.economyStartedAt, before.economyStartedAt, 'renaming never moves the payroll start');
  });

  it('world name: stored trimmed, 24 characters after trimming, characters counted as code points', async t => {
    const w = await open(t);
    const trimmed = await changed(w, () => renameWorld(w.kernel, { displayName: ' \u3000 名字两侧有空白 \u3000 ' }), 'WORLD_PROFILE_UPDATED', 'trim');
    assert.equal(trimmed.displayName, '名字两侧有空白');
    const limit = await changed(w, () => renameWorld(w.kernel, { displayName: '名'.repeat(24) }), 'WORLD_PROFILE_UPDATED', '24 characters');
    assert.equal(limit.displayName, '名'.repeat(24));
    const padded = await changed(w, () => renameWorld(w.kernel, { displayName: '  ' + '界'.repeat(24) + '  ' }), 'WORLD_PROFILE_UPDATED', '24 after trimming');
    assert.equal(padded.displayName, '界'.repeat(24));
    const astral = await changed(w, () => renameWorld(w.kernel, { displayName: ASTRAL.repeat(24) }), 'WORLD_PROFILE_UPDATED', '24 astral characters');
    assert.equal(astral.displayName, ASTRAL.repeat(24), '48 UTF-16 code units, 24 characters');
    await refused(w, () => renameWorld(w.kernel, { displayName: '名'.repeat(25) }), 400, 'INVALID_WORLD_PROFILE', '25 characters');
    await refused(w, () => renameWorld(w.kernel, { displayName: ASTRAL.repeat(25) }), 400, 'INVALID_WORLD_PROFILE', '25 astral characters');
  });

  it('world name: empty, blank, control, bidi-control and zero-width characters, line breaks and wrong types are 400 INVALID_WORLD_PROFILE', async t => {
    const w = await open(t);
    for (const [label, body] of [['empty', { displayName: '' }], ['blank', { displayName: ' \u3000 ' }], ['missing', {}], ['null', { displayName: null }],
      ['number', { displayName: 7 }], ['revision not a number', { displayName: '新名字', revision: 'x' }]] as const) {
      await refused(w, () => renameWorld(w.kernel, body), 400, 'INVALID_WORLD_PROFILE', label);
    }
    for (const [label, char] of Object.entries(FORBIDDEN)) {
      await refused(w, () => renameWorld(w.kernel, { displayName: '前' + char + '后' }), 400, 'INVALID_WORLD_PROFILE', label);
    }
  });

  it('world name: a stale revision is 409 REVISION_CONFLICT; the current one or none is accepted; a request that changes nothing keeps the revision and sends no event', async t => {
    const w = await open(t);
    const first = (await snapshot(w.kernel)).world;
    const withRevision = await changed(w, () => renameWorld(w.kernel, { displayName: '第一版', revision: first.revision }), 'WORLD_PROFILE_UPDATED', 'current revision');
    assert.equal(withRevision.revision, first.revision + 1);
    // Every fence (see fence()) renames the world once more, so the current revision is read again.
    await refused(w, () => renameWorld(w.kernel, { displayName: '过期的', revision: first.revision }), 409, 'REVISION_CONFLICT', 'stale revision');
    const future = (await snapshot(w.kernel)).world.revision + 5;
    await refused(w, () => renameWorld(w.kernel, { displayName: '未来的', revision: future }), 409, 'REVISION_CONFLICT', 'revision from the future');
    const current = (await snapshot(w.kernel)).world;
    const without = await changed(w, () => renameWorld(w.kernel, { displayName: '最后写入的' }), 'WORLD_PROFILE_UPDATED', 'no revision');
    assert.equal(without.revision, current.revision + 1);
    const latest = (await snapshot(w.kernel)).world;
    await unchanged(w, () => renameWorld(w.kernel, { displayName: latest.displayName }), latest, 'same name');
    const again = (await snapshot(w.kernel)).world;
    await unchanged(w, () => renameWorld(w.kernel, { displayName: '  ' + again.displayName + ' ' }), again, 'same name once trimmed');
  });

  it('PATCH /api/world/members/{agentId}: each field changes alone, revision 0 → 1 → …, one MEMBER_PROFILE_UPDATED per change equal to the answer', async t => {
    const w = await open(t);
    const fresh = memberOf(await snapshot(w.kernel), MEMBER);
    assert.equal(fresh.revision, 0);
    let revision = 0;
    const step = async (body: Record<string, unknown>, label: string) => {
      const member = await changed(w, () => patchMember(w.kernel, MEMBER, body), 'MEMBER_PROFILE_UPDATED', label);
      assert.equal(member.revision, ++revision, `${label}: revision up by one`);
      assert.equal(typeof member.updatedAt, 'number', label);
      assert.equal(member.known, true);
      assert.equal(member.agentId, MEMBER);
      return member;
    };
    let member = await step({ displayName: '小林' }, 'displayName');
    assert.deepEqual([member.displayName, member.tonePreset, member.toneText, member.catchphrase, member.characterKey], ['小林', 'default', '', '', null]);
    for (const preset of TONE_PRESETS.filter(p => p !== 'default').concat('default')) {
      member = await step({ tonePreset: preset }, 'tonePreset ' + preset);
      assert.equal(member.tonePreset, preset);
      assert.equal(member.displayName, '小林', 'other fields keep their value');
    }
    member = await step({ toneText: '喜欢先说结论' }, 'toneText');
    assert.equal(member.toneText, '喜欢先说结论');
    member = await step({ catchphrase: '稳了' }, 'catchphrase');
    assert.equal(member.catchphrase, '稳了');
    const catalog = await w.kernel.api<any>('GET /api/world/catalog');
    assert.equal(catalog.status, 200);
    const character = (catalog.body.items as Array<{ id: string; category: string }>).find(i => i.category === 'character');
    assert.ok(character, 'the catalog has a character');
    member = await step({ characterKey: character.id }, 'characterKey');
    assert.equal(member.characterKey, character.id);
    member = await step({ characterKey: null, displayName: null }, 'back to the defaults');
    assert.deepEqual([member.displayName, member.characterKey, member.toneText, member.catchphrase], [null, null, '喜欢先说结论', '稳了']);
    member = await step({ toneText: '', catchphrase: '' }, 'texts emptied');
    assert.deepEqual([member.toneText, member.catchphrase], ['', '']);
    assert.deepEqual(member.equipment, {});
    for (const other of (await snapshot(w.kernel)).members.filter((m: { agentId: string }) => m.agentId !== MEMBER)) {
      assert.equal(other.revision, 0, `${other.agentId} is untouched`);
    }
  });

  it('member text: stored trimmed; limits 16, 60 and 20 characters after trimming, code points counted; a blank tone text or catchphrase is empty', async t => {
    const w = await open(t);
    const set = (body: Record<string, unknown>, label: string) => changed(w, () => patchMember(w.kernel, MEMBER, body), 'MEMBER_PROFILE_UPDATED', label);
    assert.equal((await set({ displayName: '  小林 \u3000' }, 'displayName trimmed')).displayName, '小林');
    assert.equal((await set({ displayName: '名'.repeat(16) }, 'displayName 16')).displayName, '名'.repeat(16));
    assert.equal((await set({ displayName: ' ' + ASTRAL.repeat(16) + ' ' }, 'displayName 16 astral')).displayName, ASTRAL.repeat(16));
    assert.equal((await set({ toneText: ' 语'.repeat(30) + ' ' }, 'toneText trimmed')).toneText, ' 语'.repeat(30).trim());
    assert.equal((await set({ toneText: '语'.repeat(60) }, 'toneText 60')).toneText, '语'.repeat(60));
    assert.equal((await set({ toneText: ASTRAL.repeat(60) }, 'toneText 60 astral')).toneText, ASTRAL.repeat(60));
    assert.equal((await set({ catchphrase: '\u3000' + '禅'.repeat(20) + '\u3000' }, 'catchphrase 20')).catchphrase, '禅'.repeat(20));
    assert.equal((await set({ catchphrase: ASTRAL.repeat(20) }, 'catchphrase 20 astral')).catchphrase, ASTRAL.repeat(20));
    assert.equal((await set({ toneText: '   ' }, 'toneText blank')).toneText, '');
    assert.equal((await set({ catchphrase: ' \u3000 ' }, 'catchphrase blank')).catchphrase, '');
    for (const [label, body] of [
      ['displayName 17', { displayName: '名'.repeat(17) }], ['displayName 17 astral', { displayName: ASTRAL.repeat(17) }],
      ['toneText 61', { toneText: '语'.repeat(61) }], ['toneText 61 astral', { toneText: ASTRAL.repeat(61) }],
      ['catchphrase 21', { catchphrase: '禅'.repeat(21) }], ['catchphrase 21 astral', { catchphrase: ASTRAL.repeat(21) }],
    ] as const) await refused(w, () => patchMember(w.kernel, MEMBER, body), 400, 'INVALID_MEMBER_PROFILE', label);
  });

  it('member fields: every rule refuses with 400 INVALID_MEMBER_PROFILE and changes nothing', async t => {
    const w = await open(t);
    await changed(w, () => patchMember(w.kernel, MEMBER, { displayName: '小林', toneText: '温和', catchphrase: '稳了' }), 'MEMBER_PROFILE_UPDATED', 'setup');
    const catalog = await w.kernel.api<any>('GET /api/world/catalog');
    const notCharacter = (catalog.body.items as Array<{ id: string; category: string }>).find(i => i.category !== 'character');
    assert.ok(notCharacter, 'the catalog has an item that is not a character');
    const cases: Array<[string, Record<string, unknown>]> = [
      ['displayName empty', { displayName: '' }], ['displayName blank', { displayName: ' \u3000 ' }], ['displayName number', { displayName: 5 }],
      ['tonePreset unknown', { tonePreset: 'loud' }], ['tonePreset null', { tonePreset: null }], ['tonePreset case', { tonePreset: 'Warm' }],
      ['toneText null', { toneText: null }], ['toneText number', { toneText: 1 }], ['catchphrase null', { catchphrase: null }],
      ['characterKey unknown', { characterKey: 'character.no-such-person.default' }], ['characterKey not a character', { characterKey: notCharacter.id }],
      ['characterKey number', { characterKey: 3 }], ['revision not a number', { toneText: '新的', revision: 'x' }],
    ];
    for (const field of ['displayName', 'toneText', 'catchphrase']) {
      for (const [label, char] of Object.entries(FORBIDDEN)) cases.push([`${field} with ${label}`, { [field]: '前' + char + '后' }]);
    }
    for (const [label, body] of cases) await refused(w, () => patchMember(w.kernel, MEMBER, body), 400, 'INVALID_MEMBER_PROFILE', label);
    // A refused field takes the valid ones of the same request with it.
    await refused(w, () => patchMember(w.kernel, MEMBER, { displayName: '新名字', tonePreset: 'loud' }), 400, 'INVALID_MEMBER_PROFILE', 'one bad field of two');
  });

  it('member profile: a stale revision is 409 REVISION_CONFLICT; the current one or none is accepted; a request that changes nothing keeps the revision and sends no event', async t => {
    const w = await open(t);
    const first = await changed(w, () => patchMember(w.kernel, MEMBER, { displayName: '小林', revision: 0 }), 'MEMBER_PROFILE_UPDATED', 'revision 0 of a fresh profile');
    assert.equal(first.revision, 1);
    await refused(w, () => patchMember(w.kernel, MEMBER, { displayName: '过期', revision: 0 }), 409, 'REVISION_CONFLICT', 'stale revision');
    await refused(w, () => patchMember(w.kernel, MEMBER, { displayName: '未来', revision: 9 }), 409, 'REVISION_CONFLICT', 'revision from the future');
    const second = await changed(w, () => patchMember(w.kernel, MEMBER, { catchphrase: '稳了', revision: 1 }), 'MEMBER_PROFILE_UPDATED', 'current revision');
    assert.equal(second.revision, 2);
    const third = await changed(w, () => patchMember(w.kernel, MEMBER, { tonePreset: 'calm' }), 'MEMBER_PROFILE_UPDATED', 'no revision');
    assert.equal(third.revision, 3);
    await unchanged(w, () => patchMember(w.kernel, MEMBER, {}), third, 'empty request');
    await unchanged(w, () => patchMember(w.kernel, MEMBER, { displayName: ' 小林 ', catchphrase: '稳了', tonePreset: 'calm' }), third, 'same values');
    await unchanged(w, () => patchMember(w.kernel, MEMBER, { catchphrase: '稳了', revision: 3 }), third, 'same value with the current revision');
  });

  it('an unknown member is 404 MEMBER_NOT_FOUND and gets no profile; a malformed agentId is refused', async t => {
    const w = await open(t);
    await refused(w, () => patchMember(w.kernel, 'no-such-member', { displayName: '幽灵' }), 404, 'MEMBER_NOT_FOUND', 'unknown member');
    await refused(w, () => patchMember(w.kernel, 'no-such-member', {}), 404, 'MEMBER_NOT_FOUND', 'unknown member, empty request');
    assert.equal(memberOf(await snapshot(w.kernel), 'no-such-member'), undefined);
    // The contract restricts agentId to 1..128 of [A-Za-z0-9._:@-] but names no code for a
    // malformed one: a refusal with a code the route declares (400 or 404) is what it allows.
    for (const agentId of ['bad id', 'x'.repeat(129), '名字', 'a/b']) {
      const before = await snapshot(w.kernel);
      const answer = await patchMember(w.kernel, agentId, { displayName: '坏' });
      assert.ok([400, 404].includes(answer.status), `${JSON.stringify(agentId)}: ${answer.status}`);
      assert.equal(answer.body.code, answer.status === 400 ? 'INVALID_MEMBER_PROFILE' : 'MEMBER_NOT_FOUND');
      assert.deepEqual(await snapshot(w.kernel), before);
    }
  });

  it('a member that is no longer installed keeps its profile with known = false and can still be edited', async t => {
    const w = await open(t);
    const provider = await w.kernel.api<any>('POST /api/providers', { body: { name: '世界服务商', type: 'openai-compatible', baseUrl: 'https://example.invalid/v1', apiKey: 'sk-world-profile-0123456789', models: ['m'] } });
    assert.equal(provider.status, 200, JSON.stringify(provider.body));
    const providers = await w.kernel.api<any>('GET /api/providers');
    const providerId = providers.body.providers.find((p: { name: string }) => p.name === '世界服务商').id;
    const created = await w.kernel.api<any>('POST /api/custom-agents', { body: { name: 'world-helper', displayName: '世界助手', providerId, modelId: 'm' } });
    assert.equal(created.status, 200, JSON.stringify(created.body));
    const agents = await w.kernel.api<any>('GET /api/agents');
    const agent = (agents.body.agents as Array<{ id: string; displayName: string }>).find(a => a.displayName === '世界助手');
    assert.ok(agent, 'the custom member is listed: ' + JSON.stringify(agents.body.agents.map((a: { id: string }) => a.id)));
    assert.equal(memberOf(await snapshot(w.kernel), agent.id)?.known, true);
    const edited = await changed(w, () => patchMember(w.kernel, agent.id, { displayName: '小助' }), 'MEMBER_PROFILE_UPDATED', 'custom member');
    assert.equal(edited.known, true);
    const removed = await w.kernel.api<any>('DELETE /api/custom-agents/{id}', { params: { id: created.body.customAgent.id } });
    assert.equal(removed.status, 200);
    const gone = memberOf(await snapshot(w.kernel), agent.id);
    assert.deepEqual(gone, { ...edited, known: false }, 'profile kept, known = false');
    const again = await changed(w, () => patchMember(w.kernel, agent.id, { catchphrase: '还在' }), 'MEMBER_PROFILE_UPDATED', 'uninstalled member');
    assert.deepEqual([again.known, again.revision, again.displayName, again.catchphrase], [false, edited.revision + 1, '小助', '还在']);
  });

  it('profiles survive a restart unchanged', async t => {
    const w = await open(t);
    await changed(w, () => renameWorld(w.kernel, { displayName: '重启前的名字' }), 'WORLD_PROFILE_UPDATED', 'world');
    await changed(w, () => patchMember(w.kernel, MEMBER, { displayName: '小林', tonePreset: 'humorous', toneText: '爱讲冷笑话', catchphrase: '妙啊' }), 'MEMBER_PROFILE_UPDATED', 'member');
    const before = await snapshot(w.kernel);
    await w.kernel.stop();
    const second = await startKernel(t, { reuse: { root: w.kernel.root, home: w.kernel.home, workspace: w.kernel.workspace } });
    const after = await snapshot(second);
    assert.deepEqual(after.world, before.world);
    assert.deepEqual(memberOf(after, MEMBER), memberOf(before, MEMBER));
    assert.deepEqual(after, before, 'the whole snapshot is the same');
  });

  it('a database upgraded from version 4 answers the world snapshot with defaults, its old session still there', async t => {
    const startedBefore = Date.now();
    const kernel = await startKernel(t, { prepare: folders => seedVersion4(folders.home, folders.workspace) });
    const snap = await snapshot(kernel);
    assert.ok(snap.world.economyStartedAt >= startedBefore - 1000 && snap.world.economyStartedAt <= Date.now(), 'payroll starts at the upgrade');
    assert.ok(snap.members.length > 0 && snap.members.every((m: { revision: number; known: boolean }) => m.revision === 0 && m.known));
    assert.deepEqual([snap.balances, snap.inventory, snap.ledgerHead], [{ treasury: 0, members: {} }, [], 0]);
    const old = await kernel.api<any>('GET /api/sessions/{id}', { params: { id: 'old' } });
    assert.equal(old.status, 200);
    assert.equal(old.body.session.session.title, '旧版会话');
  });

  it('no world event on the socket broke the schema', async t => {
    const w = await open(t);
    await changed(w, () => patchMember(w.kernel, MEMBER, { displayName: '小林' }), 'MEMBER_PROFILE_UPDATED', 'member');
    const event = await w.events.waitFor('MEMBER_PROFILE_UPDATED', e => e.member.agentId === MEMBER && e.member.displayName === '小林');
    assert.equal(event.member.revision, 1);
    assert.deepEqual(w.events.invalid.map(e => e.message), []);
  });
});
