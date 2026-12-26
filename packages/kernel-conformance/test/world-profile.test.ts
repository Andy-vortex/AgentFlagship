import assert from 'node:assert/strict';
import { DatabaseSync } from 'node:sqlite';
import { describe, it, type TestContext } from 'node:test';
import { kernelFeatures, startKernel, type EventSocket, type Kernel } from '../src/kernel.js';
import { dbPath, seedVersion4 } from '../src/world-db.js';

// World and member profiles (stage 2), against docs/kernel-contract/world-operations.json
// (GET /api/world, PATCH /api/world/profile, PATCH /api/world/members/{agentId}), the events
// WORLD_PROFILE_UPDATED and MEMBER_PROFILE_UPDATED in ws/server-events.schema.json and the comments
// of packages/shared/src/world.ts (text is stored trimmed, limits count characters after trimming,
// `revision`). Every response is checked against openapi.yaml by kernel.api(), so every error
// status and code a case meets must be one the contract declares for the route.
// The session title rule (PATCH /api/sessions/{id}) is in sessions.test.ts, not here.
// Where the contract was silent, the planner's rulings on the W6 report decide (cited as "ruling N"):
// 1 a request that changes nothing keeps revision and updatedAt and sends no event; 2 the world's
// revision starts at 1, a member's at 0; 4 text is trimmed first (the JavaScript trim() set: with
// U+FEFF and U+3000, without U+0085), then checked; 5 a malformed agentId is 400
// INVALID_MEMBER_PROFILE; 6 PATCH {} on a never edited member writes nothing; 7 U+200D only between
// emoji.
//
// The world routes exist in the Rust kernel only; a kernel that has them is announced by listing
// `world` in AO_KERNEL_FEATURES, otherwise the file is skipped.
const features = kernelFeatures();
const skip = features.includes('world') ? false : 'AO_KERNEL_FEATURES does not list world';

const TONE_PRESETS = ['default', 'warm', 'concise', 'humorous', 'formal', 'calm', 'energetic'];
/** A member every kernel under test has: the suite puts a stub `codex` first on PATH. */
const MEMBER = 'codex';
/** Characters the text rules refuse inside a name: control (Cc), bidi controls, zero-width. */
const FORBIDDEN = {
  'NUL': '\u0000', 'BEL': '\u0007', 'TAB': '\t', 'LF': '\n', 'VT': '\u000b', 'FF': '\f', 'CR': '\r', 'ESC': '\u001b', 'DEL': '\u007f',
  'NEL U+0085 (C1)': '\u0085', 'APC U+009F (C1)': '\u009f',
  'LINE SEPARATOR U+2028': '\u2028', 'PARAGRAPH SEPARATOR U+2029': '\u2029',
  'ALM U+061C': '\u061c', 'LRM U+200E': '\u200e', 'RLM U+200F': '\u200f',
  'LRE U+202A': '\u202a', 'RLE U+202B': '\u202b', 'PDF U+202C': '\u202c', 'LRO U+202D': '\u202d', 'RLO U+202E': '\u202e',
  'LRI U+2066': '\u2066', 'RLI U+2067': '\u2067', 'FSI U+2068': '\u2068', 'PDI U+2069': '\u2069',
  'ZWSP U+200B': '\u200b', 'ZWNJ U+200C': '\u200c', 'ZWJ U+200D between letters': '\u200d', 'WJ U+2060': '\u2060',
  'MVS U+180E': '\u180e', 'BOM U+FEFF': '\ufeff',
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

describe('world profile', { skip }, () => {
  it('GET /api/world on a new database: the contract shape, every current member with a default profile, empty balances and inventory', async t => {
    const startedBefore = Date.now();
    const { kernel } = await open(t);
    const snap = await snapshot(kernel);
    const world = snap.world;
    assert.ok(chars(world.displayName) >= 1 && chars(world.displayName) <= 24, 'a default world name within the limit');
    assert.equal(world.displayName, world.displayName.trim(), 'stored trimmed');
    assert.equal(world.revision, 1, 'the world revision starts at 1 (ruling 2)');
    assert.ok(Number.isInteger(world.updatedAt) && Number.isInteger(world.economyStartedAt));
    assert.ok(world.economyStartedAt >= startedBefore - 1000 && world.economyStartedAt <= Date.now(), 'payroll starts when the database was created');
    const agents = await kernel.api<any>('GET /api/agents');
    assert.equal(agents.status, 200);
    const ids = (agents.body.agents as Array<{ id: string }>).map(a => a.id).sort();
    assert.ok(ids.includes(MEMBER));
    assert.deepEqual((snap.members as Array<{ agentId: string }>).map(m => m.agentId).sort(), ids, 'every current member, nobody else');
    for (const member of snap.members) {
      assert.deepEqual(member, {
        agentId: member.agentId, displayName: null, characterKey: null, tonePreset: 'default', toneText: '', catchphrase: '', pinnedBadge: null, habit: '',
        equipment: {}, revision: 0, updatedAt: null, known: true,
      }, member.agentId);
    }
    assert.deepEqual(snap.balances, { treasury: 0, members: {} });
    assert.deepEqual(snap.inventory, []);
    assert.equal(snap.ledgerHead, 0);
    assert.ok(snap.catalogVersion.length > 0);
    assert.equal(snap.milestonesSeen, null, 'nobody has looked yet');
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
    member = await step({ habit: ' 咖啡控 ' }, 'habit');
    assert.deepEqual([member.habit, member.catchphrase], ['咖啡控', '']);
    member = await step({ habit: '' }, 'habit emptied');
    assert.equal(member.habit, '');
    assert.deepEqual(member.equipment, {});
    // The aid is a free look (SW-C): in the answer only while one is chosen.
    assert.equal('aid' in member, false);
    for (const aid of ['cane', 'wheelchair-blue']) {
      member = await step({ aid }, 'aid ' + aid);
      assert.equal(member.aid, aid);
    }
    member = await step({ aid: null }, 'aid put away');
    assert.equal('aid' in member, false);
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
      ['habit 21', { habit: '禅'.repeat(21) }],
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
      ['toneText null', { toneText: null }], ['toneText number', { toneText: 1 }], ['catchphrase null', { catchphrase: null }], ['habit null', { habit: null }],
      ['characterKey unknown', { characterKey: 'character.no-such-person.default' }], ['characterKey not a character', { characterKey: notCharacter.id }],
      ['characterKey number', { characterKey: 3 }], ['pinnedBadge not reached', { pinnedBadge: 'member-delivery-1' }],
      ['pinnedBadge of the company', { pinnedBadge: 'delivery-1' }], ['pinnedBadge unknown', { pinnedBadge: 'no-such-badge' }], ['pinnedBadge number', { pinnedBadge: 1 }], ['revision not a number', { toneText: '新的', revision: 'x' }],
      ['aid unknown', { aid: 'jetpack' }], ['aid empty', { aid: '' }], ['aid number', { aid: 1 }],
    ];
    for (const field of ['displayName', 'toneText', 'catchphrase', 'habit']) {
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
    // agentId is 1..128 of [A-Za-z0-9._:@-]; anything else is 400 INVALID_MEMBER_PROFILE (ruling 5).
    for (const agentId of ['bad id', 'x'.repeat(129), '名字', 'a/b', 'a#b']) {
      await refused(w, () => patchMember(w.kernel, agentId, { displayName: '坏' }), 400, 'INVALID_MEMBER_PROFILE', `agentId ${JSON.stringify(agentId)}`);
    }
    const longest = 'x'.repeat(128);
    await refused(w, () => patchMember(w.kernel, longest, { displayName: '长' }), 404, 'MEMBER_NOT_FOUND', '128 characters: well formed, unknown');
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
    await changed(w, () => patchMember(w.kernel, MEMBER, { displayName: '小林', tonePreset: 'humorous', toneText: '爱讲冷笑话', catchphrase: '妙啊', aid: 'wheelchair-power' }), 'MEMBER_PROFILE_UPDATED', 'member');
    const before = await snapshot(w.kernel);
    await w.kernel.stop();
    const second = await startKernel(t, { reuse: { root: w.kernel.root, home: w.kernel.home, workspace: w.kernel.workspace } });
    const after = await snapshot(second);
    assert.equal(memberOf(after, MEMBER).aid, 'wheelchair-power');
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

  it('text is trimmed with the trim() set of JavaScript before it is checked: TAB, line breaks, U+FEFF and other spaces at either end go; U+0085, U+180E and hidden characters do not (ruling 4)', async t => {
    const w = await open(t);
    const ends: Array<[string, string]> = [['TAB and LF', '\t名字\n'], ['CR LF', '\r\n名字 '], ['VT and FF', '\u000b名字\f'], ['U+FEFF', '\ufeff名字\ufeff'],
      ['U+2028 and U+2029', '\u2028名字\u2029'], ['no-break and other spaces', '\u00a0\u1680\u2000\u200a\u202f\u205f\u3000名字\u3000'],
      ['mixed', ' \t\u3000\ufeff名字\r\n\u3000']];
    for (const [label, sent] of ends) {
      const world = await changed(w, () => renameWorld(w.kernel, { displayName: sent }), 'WORLD_PROFILE_UPDATED', 'world name, ' + label);
      assert.equal(world.displayName, '名字', label);
      await changed(w, () => renameWorld(w.kernel, { displayName: '别的名字' }), 'WORLD_PROFILE_UPDATED', 'rename in between');
    }
    await refused(w, () => renameWorld(w.kernel, { displayName: '\t\u3000\ufeff\n' }), 400, 'INVALID_WORLD_PROFILE', 'nothing left after trimming');
    for (const [label, sent] of [['U+0085 at the start', '\u0085名字'], ['U+0085 at the end', '名字\u0085'], ['U+180E at the start', '\u180e名字'],
      ['a bidi override at the start', '\u202e名字'], ['a zero width space at the end', '名字\u200b']] as const) {
      await refused(w, () => renameWorld(w.kernel, { displayName: sent }), 400, 'INVALID_WORLD_PROFILE', label + ' is not trimmed');
    }
    const member = await changed(w, () => patchMember(w.kernel, MEMBER, { displayName: '\t小林\n', toneText: '\ufeff语气\r\n', catchphrase: '\n稳了\ufeff' }), 'MEMBER_PROFILE_UPDATED', 'member texts');
    assert.deepEqual([member.displayName, member.toneText, member.catchphrase], ['小林', '语气', '稳了']);
    const blank = await changed(w, () => patchMember(w.kernel, MEMBER, { toneText: '\n\t\ufeff', catchphrase: '\r\n' }), 'MEMBER_PROFILE_UPDATED', 'blank texts');
    assert.deepEqual([blank.toneText, blank.catchphrase], ['', '']);
    for (const field of ['displayName', 'toneText', 'catchphrase']) {
      await refused(w, () => patchMember(w.kernel, MEMBER, { [field]: '\u0085小林' }), 400, 'INVALID_MEMBER_PROFILE', field + ' starting with U+0085');
    }
  });

  it('PATCH {} on a member never edited answers its default profile and writes nothing: revision 0, updatedAt null, no event, no row (ruling 6)', async t => {
    const w = await open(t);
    const before = memberOf(await snapshot(w.kernel), MEMBER);
    assert.deepEqual([before.revision, before.updatedAt], [0, null]);
    await unchanged(w, () => patchMember(w.kernel, MEMBER, {}), before, 'empty request');
    await unchanged(w, () => patchMember(w.kernel, MEMBER, { displayName: null, characterKey: null, tonePreset: 'default', toneText: ' ', catchphrase: '' }), before, 'the defaults again');
    await w.kernel.stop();
    const db = new DatabaseSync(dbPath(w.kernel.home), { readOnly: true });
    try {
      assert.equal(Number((db.prepare('SELECT count(*) AS n FROM member_profiles').get() as { n: number }).n), 0, 'no profile row was written');
    } finally { db.close(); }
  });

  it('U+200D joins emoji only: combined emoji are accepted, a joiner elsewhere is refused (ruling 7)', async t => {
    const w = await open(t);
    // Allowed when the character before is in U+2190–U+2BFF or U+1F000–U+1FAFF or is U+FE0F, and the
    // one after is in U+2190–U+2BFF or U+1F000–U+1FAFF.
    const allowed: Array<[string, string]> = [['technologist', '👨\u200d💻'], ['heart on fire', '\u2764\ufe0f\u200d🔥'], ['family', '👨\u200d👩\u200d👧'],
      ['between words', '小林👩\u200d🔬在'], ['after a skin tone', '👩🏽\u200d💻'], ['rainbow flag', '🏳\ufe0f\u200d🌈'],
      ['range ends U+2190 and U+2BFF', '\u2190\u200d\u2bff'], ['range ends U+1F000 and U+1FAFF', '\u{1f000}\u200d\u{1faff}']];
    for (const [label, text] of allowed) {
      const member = await changed(w, () => patchMember(w.kernel, MEMBER, { displayName: text }), 'MEMBER_PROFILE_UPDATED', label);
      assert.equal(member.displayName, text, label);
      const world = await changed(w, () => renameWorld(w.kernel, { displayName: text }), 'WORLD_PROFILE_UPDATED', 'world ' + label);
      assert.equal(world.displayName, text);
    }
    const tone = await changed(w, () => patchMember(w.kernel, MEMBER, { toneText: '爱用👨\u200d💻', catchphrase: '\u2764\ufe0f\u200d🔥' }), 'MEMBER_PROFILE_UPDATED', 'tone text and catchphrase');
    assert.deepEqual([tone.toneText, tone.catchphrase], ['爱用👨\u200d💻', '\u2764\ufe0f\u200d🔥']);
    const refusedJoins: Array<[string, string]> = [['between letters', '小\u200d林'], ['alone', '\u200d'], ['at the start', '\u200d小林'], ['at the end', '小林\u200d'],
      ['after an emoji at the end', '👨\u200d'], ['before an emoji at the start', '\u200d👨'], ['letter then emoji', '林\u200d👨'], ['emoji then letter', '👨\u200d林'],
      ['two joiners', '👨\u200d\u200d💻'], ['after U+218F, below the range', '\u218f\u200d💻'], ['before U+2C00, above the range', '👨\u200d\u2c00'],
      ['before U+1FB00, above the range', '👨\u200d\u{1fb00}'], ['before U+FE0F', '👨\u200d\ufe0f'], ['before a space trimmed away', '👨\u200d ']];
    for (const [label, text] of refusedJoins) {
      await refused(w, () => patchMember(w.kernel, MEMBER, { displayName: text }), 400, 'INVALID_MEMBER_PROFILE', 'member ' + label);
      await refused(w, () => renameWorld(w.kernel, { displayName: text }), 400, 'INVALID_WORLD_PROFILE', 'world ' + label);
    }
  });

  it('markup is plain text: stored and answered as sent', async t => {
    const w = await open(t);
    const member = await changed(w, () => patchMember(w.kernel, MEMBER, { displayName: '<b>小林</b>', catchphrase: '<b>&amp;</b>', toneText: '<script>alert(1)</script> &lt;' }), 'MEMBER_PROFILE_UPDATED', 'markup');
    assert.deepEqual([member.displayName, member.catchphrase, member.toneText], ['<b>小林</b>', '<b>&amp;</b>', '<script>alert(1)</script> &lt;']);
  });

  it('no world event on the socket broke the schema', async t => {
    const w = await open(t);
    await changed(w, () => patchMember(w.kernel, MEMBER, { displayName: '小林' }), 'MEMBER_PROFILE_UPDATED', 'member');
    const event = await w.events.waitFor('MEMBER_PROFILE_UPDATED', e => e.member.agentId === MEMBER && e.member.displayName === '小林');
    assert.equal(event.member.revision, 1);
    assert.deepEqual(w.events.invalid.map(e => e.message), []);
  });
});
