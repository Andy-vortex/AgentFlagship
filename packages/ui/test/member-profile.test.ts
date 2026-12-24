import assert from 'node:assert/strict';
import test from 'node:test';
import type { WorldMemberProfile } from '@agent-office/shared';
import type { WorldAdapter } from '../src/world/api.ts';
import type { FixtureWorldOptions } from '../src/world/fixture.ts';
import type { ProfileDraft } from '../src/components/world/memberProfileForm.ts';
import { createHttpWorldAdapter, describeWorldFailure, setWorldAdapter } from '../src/world/api.ts';
import { createFixtureWorld } from '../src/world/fixture.ts';
import { memberNameText, selectMemberDisplayName, selectMemberName } from '../src/world/model.ts';
import { FIXTURE_CATALOG } from '../src/world/fixture.ts';
import { useWorldStore } from '../src/world/store.ts';
import {
  canEditProfile,
  canSave,
  changedElsewhere,
  characterChoices,
  closeNeedsConfirm,
  draftFromProfile,
  draftProblems,
  fieldProblem,
  isDirty,
  profileCommands,
  profilePatch,
  remainingChars,
  submitProfile,
  TONE_COPY,
  TONE_NOTE,
  TONE_PRESETS,
  withWorldNames,
} from '../src/components/world/memberProfileForm.ts';

const store = () => useWorldStore.getState();
const update = (agentId: string, patch: Parameters<ReturnType<typeof store>['updateMemberProfile']>[1]) => store().updateMemberProfile(agentId, patch);
const AGENTS = [{ id: 'a', displayName: 'Claude Code' }, { id: 'b', displayName: 'Codex' }];

async function install(options: FixtureWorldOptions = {}, override: Partial<WorldAdapter> = {}) {
  store().reset();
  const fx = createFixtureWorld({ seed: false, agents: ['a', 'b'], now: () => 1000, ...options });
  const api = createHttpWorldAdapter(fx.fetch);
  setWorldAdapter({ ...api, subscribe: fx.subscribe, ...override });
  await store().load();
  return { fx, api };
}

const patches = (fx: ReturnType<typeof createFixtureWorld>) => fx.requests.filter((r) => r.method === 'PATCH');
const member = (id: string) => store().members[id] as WorldMemberProfile;
const edit = (base: WorldMemberProfile, change: Partial<ProfileDraft>): ProfileDraft => ({ ...draftFromProfile(base), ...change });

function profile(over: Partial<WorldMemberProfile> = {}): WorldMemberProfile {
  return {
    agentId: 'a', displayName: null, characterKey: null, tonePreset: 'default', toneText: '', catchphrase: '',
    equipment: {}, revision: 0, updatedAt: null, known: true, ...over,
  };
}

// ---- pure form state ------------------------------------------------------------------

test('profile form: seven tone presets, each with a Chinese name and a line; the note says tone only', () => {
  assert.deepEqual([...TONE_PRESETS], ['default', 'warm', 'concise', 'humorous', 'formal', 'calm', 'energetic']);
  for (const preset of TONE_PRESETS) {
    assert.match(TONE_COPY[preset].name, /[\u4e00-\u9fff]/);
    assert.ok(TONE_COPY[preset].hint.length > 4, preset);
  }
  assert.match(TONE_NOTE, /只影响/);
  assert.match(TONE_NOTE, /不影响分工和派活/);
});

test('profile form: characters left count the trimmed text in code points; limits 16, 60, 20', () => {
  assert.equal(remainingChars('displayName', ''), 16);
  assert.equal(remainingChars('displayName', '  小林  '), 14);
  assert.equal(remainingChars('displayName', '😀'.repeat(16)), 0);
  assert.equal(remainingChars('displayName', '字'.repeat(17)), -1);
  assert.equal(remainingChars('toneText', 'x'.repeat(60)), 0);
  assert.equal(remainingChars('catchphrase', 'x'.repeat(21)), -1);
});

test('profile form: live checks per field; an empty display name is allowed (back to the tool name)', () => {
  assert.equal(fieldProblem('displayName', ''), null);
  assert.equal(fieldProblem('displayName', '   '), null);
  assert.equal(fieldProblem('displayName', '字'.repeat(16)), null);
  assert.equal(fieldProblem('displayName', '字'.repeat(17)), '最多 16 个字');
  assert.equal(fieldProblem('toneText', 'x'.repeat(61)), '最多 60 个字');
  assert.equal(fieldProblem('catchphrase', 'x'.repeat(21)), '最多 20 个字');
  assert.equal(fieldProblem('catchphrase', '稳\n了'), '不能包含换行或不可见的控制字符');
  assert.equal(fieldProblem('toneText', '先说\u200b结论'), '不能包含换行或不可见的控制字符');
  assert.equal(fieldProblem('displayName', '小\u0007林'), '不能包含换行或不可见的控制字符');
  assert.equal(fieldProblem('toneText', ''), null);
  assert.deepEqual(Object.keys(draftProblems({ displayName: '字'.repeat(17), tonePreset: 'warm', toneText: '', catchphrase: 'x'.repeat(21), characterKey: null })), ['displayName', 'catchphrase']);
});

test('profile form: the patch holds only changed fields, trimmed; a cleared name is null', () => {
  const base = profile({ displayName: '小林', toneText: '先说结论', catchphrase: '稳了' });
  assert.deepEqual(profilePatch(base, draftFromProfile(base)), {});
  assert.deepEqual(profilePatch(base, edit(base, { displayName: '  小林 ', catchphrase: ' 稳了' })), {}, 'whitespace only is no change');
  assert.deepEqual(profilePatch(base, edit(base, { catchphrase: '  好嘞 ' })), { catchphrase: '好嘞' });
  assert.deepEqual(profilePatch(base, edit(base, { tonePreset: 'calm' })), { tonePreset: 'calm' });
  assert.deepEqual(profilePatch(base, edit(base, { displayName: '   ' })), { displayName: null });
  assert.deepEqual(profilePatch(profile(), edit(profile(), { displayName: '' })), {}, 'no name stays no name');
  assert.deepEqual(profilePatch(base, edit(base, { displayName: '老林', toneText: '' })), { displayName: '老林', toneText: '' });
});

test('profile form: save needs a change, valid fields and no save on its way; closing asks when something is unsaved', () => {
  const base = profile();
  const same = draftFromProfile(base);
  const changed = edit(base, { catchphrase: '稳了' });
  const bad = edit(base, { catchphrase: 'x'.repeat(21) });
  assert.equal(isDirty(base, same), false);
  assert.equal(canSave({ base, draft: same, saving: false }), false, 'nothing changed');
  assert.equal(canSave({ base, draft: changed, saving: false }), true);
  assert.equal(canSave({ base, draft: changed, saving: true }), false, 'no second submit while saving');
  assert.equal(canSave({ base, draft: bad, saving: false }), false, 'a field over its limit');
  assert.equal(closeNeedsConfirm({ base, draft: same, saving: false }), false);
  assert.equal(closeNeedsConfirm({ base, draft: changed, saving: false }), true);
  assert.equal(closeNeedsConfirm({ base, draft: same, saving: true }), true);
  assert.equal(changedElsewhere(base, base), false);
  assert.equal(changedElsewhere(base, { ...base, revision: 1, catchphrase: '别处改的' }), true);
  assert.equal(changedElsewhere(base, { ...base, revision: 1, pinnedBadge: 'member-delivery-1' }), false, 'a badge put on from the next page is no edit of this form');
  assert.equal(changedElsewhere(base, { ...base, revision: 0, catchphrase: '别处改的' }), false, 'not newer');
  assert.equal(changedElsewhere(base, null), false);
});

test('profile form: entries show only when the world is loaded and the member has a profile', () => {
  const p = profile();
  assert.equal(canEditProfile('ready', p), true);
  assert.equal(canEditProfile('ready', null), false);
  for (const status of ['idle', 'loading', 'error', 'unavailable'] as const) assert.equal(canEditProfile(status, p), false, status);
  assert.deepEqual(profileCommands({ status: 'unavailable', members: { a: p } }, AGENTS), []);
  assert.deepEqual(profileCommands({ status: 'idle', members: {} }, AGENTS), []);
});

test('profile form: world names go onto the 3D profiles; the same map when nothing changes', () => {
  const profiles = new Map([['a', { displayName: 'Claude Code', toolName: 'Claude Code' }], ['b', { displayName: 'Codex', toolName: 'Codex' }]]);
  assert.equal(withWorldNames(profiles, null), profiles, 'world not loaded');
  assert.equal(withWorldNames(profiles, { a: { displayName: null } }), profiles);
  const named = withWorldNames(profiles, { a: { displayName: '小林' }, b: { displayName: null } });
  assert.notEqual(named, profiles);
  assert.deepEqual(named.get('a'), { displayName: '小林', toolName: 'Claude Code' }, 'tool name kept for nameWithTool');
  assert.equal(named.get('b'), profiles.get('b'));
});

// ---- saving through the world store and the fake kernel ---------------------------------------------

test('profile save: only the changed field goes out, with the revision; the store holds the saved profile', async () => {
  const { fx } = await install();
  const base = member('a');
  const result = await submitProfile(update, 'a', base, edit(base, { catchphrase: '  稳了 ' }));
  assert.deepEqual(result, { kind: 'saved' });
  const sent = patches(fx);
  assert.equal(sent.length, 1);
  assert.equal(sent[0].path, '/api/world/members/a');
  assert.deepEqual(sent[0].body, { catchphrase: '稳了', revision: 0 });
  assert.equal(member('a').catchphrase, '稳了');
  assert.equal(member('a').revision, 1);

  const next = member('a');
  assert.deepEqual(await submitProfile(update, 'a', next, edit(next, { tonePreset: 'warm', toneText: '先说结论' })), { kind: 'saved' });
  assert.deepEqual(patches(fx)[1].body, { tonePreset: 'warm', toneText: '先说结论', revision: 1 });
});

test('profile save: every refused field and an unchanged draft send nothing', async () => {
  const { fx } = await install();
  const base = member('a');
  const refused: Array<Partial<ProfileDraft>> = [
    { displayName: '字'.repeat(17) },
    { displayName: '小\n林' },
    { toneText: 'x'.repeat(61) },
    { toneText: '一行\t两行' },
    { catchphrase: 'x'.repeat(21) },
    { catchphrase: '稳\u202e了' },
  ];
  for (const change of refused) {
    const result = await submitProfile(update, 'a', base, edit(base, change));
    assert.equal(result.kind, 'invalid', JSON.stringify(change));
  }
  assert.deepEqual(await submitProfile(update, 'a', base, draftFromProfile(base)), { kind: 'unchanged' });
  assert.equal(patches(fx).length, 0);
  assert.equal(member('a'), base, 'nothing optimistic either');
});

test('profile save: optimistic while in flight, rolled back on failure with the shared copy', async () => {
  let release!: () => void;
  const gate = new Promise<void>((r) => { release = r; });
  await install({}, {
    async updateMemberProfile() {
      await gate;
      return { ok: false, error: { kind: 'network', message: 'Failed to fetch' } };
    },
  });
  const base = member('a');
  const pending = submitProfile(update, 'a', base, edit(base, { displayName: '小林' }));
  assert.equal(member('a').displayName, '小林', 'shown at once');
  assert.equal(selectMemberDisplayName(store(), 'a', AGENTS), '小林');
  release();
  const result = await pending;
  assert.equal(result.kind, 'failed');
  assert.equal(member('a'), base, 'rolled back to the very same object');
  if (result.kind === 'failed') {
    assert.match(describeWorldFailure('updateMemberProfile', result.error).headline, /^保存成员资料失败：/);
  }
});

test('profile save: changed elsewhere -> conflict, the latest copy is loaded, the draft can be saved again on top', async () => {
  const { fx, api } = await install({ eventDelivery: 'manual' });
  const base = member('a');
  // Another window renames the member; this window has not heard of it yet.
  assert.equal((await api.updateMemberProfile('a', { catchphrase: '别处的口头禅', revision: 0 })).ok, true);
  assert.equal(member('a').revision, 0);
  const draft = edit(base, { displayName: '小林' });
  const result = await submitProfile(update, 'a', base, draft);
  assert.equal(result.kind, 'conflict');
  if (result.kind === 'conflict') {
    const copy = describeWorldFailure('updateMemberProfile', result.error);
    assert.match(copy.headline, /资料刚被改过，已载入最新版本/);
  }
  assert.equal(member('a').revision, 1, 'the store reloaded the latest copy');
  assert.equal(member('a').displayName, null, 'the optimistic name was rolled back');
  assert.equal(changedElsewhere(base, member('a')), true);
  // 「用最新的重新编辑」 starts from the latest copy.
  assert.deepEqual(draftFromProfile(member('a')).catchphrase, '别处的口头禅');
  // Saving the kept draft again sends only the name, so the change made elsewhere stays.
  assert.deepEqual(await submitProfile(update, 'a', base, draft), { kind: 'saved' });
  assert.deepEqual(patches(fx).at(-1)?.body, { displayName: '小林', revision: 1 });
  assert.equal(member('a').displayName, '小林');
  assert.equal(member('a').catchphrase, '别处的口头禅');
  fx.flushEvents();
  assert.equal(member('a').displayName, '小林', 'late events change nothing');
});

test('profile save: clearing the display name sends null and the tool name shows again', async () => {
  const { fx } = await install();
  let base = member('a');
  await submitProfile(update, 'a', base, edit(base, { displayName: '小林' }));
  assert.equal(selectMemberDisplayName(store(), 'a', AGENTS), '小林');
  base = member('a');
  assert.deepEqual(await submitProfile(update, 'a', base, edit(base, { displayName: '  ' })), { kind: 'saved' });
  assert.deepEqual(patches(fx).at(-1)?.body, { displayName: null, revision: 1 });
  assert.equal(member('a').displayName, null);
  assert.equal(selectMemberDisplayName(store(), 'a', AGENTS), 'Claude Code');
});

test('profile save: an uninstalled member keeps its profile (known = false), is listed last and can still be edited', async () => {
  const { fx } = await install();
  await submitProfile(update, 'b', member('b'), edit(member('b'), { displayName: '老周' }));
  fx.setAgents(['a']);
  await store().load();
  assert.equal(member('b').known, false);
  assert.equal(canEditProfile(store().status, member('b')), true);
  const commands = profileCommands(store(), [AGENTS[0]]);
  assert.deepEqual(commands.map((c) => [c.agentId, c.name, c.tool, c.known]), [['a', 'Claude Code', 'Claude Code', true], ['b', '老周', 'b', false]]);
  const base = member('b');
  assert.deepEqual(await submitProfile(update, 'b', base, edit(base, { catchphrase: '我还在' })), { kind: 'saved' });
  assert.equal(member('b').catchphrase, '我还在');
  assert.equal(member('b').known, false);
});

test('profile entries: a kernel without world routes hides every entry and nothing is sent', async () => {
  store().reset();
  const fx = createFixtureWorld({ seed: false, agents: ['a', 'b'] });
  fx.setUnavailable(404);
  setWorldAdapter({ ...createHttpWorldAdapter(fx.fetch), subscribe: fx.subscribe });
  assert.equal(canEditProfile(store().status, store().members.a), false, 'idle: not yet');
  await store().load();
  assert.equal(store().status, 'unavailable');
  assert.equal(canEditProfile(store().status, store().members.a), false);
  assert.deepEqual(profileCommands(store(), AGENTS), []);
  const profiles = new Map([['a', { displayName: 'Claude Code' }]]);
  assert.equal(withWorldNames(profiles, store().status === 'ready' ? store().members : null), profiles);
  const result = await submitProfile(update, 'a', profile(), edit(profile(), { catchphrase: 'x' }));
  assert.equal(result.kind, 'failed');
  assert.equal(fx.requests.filter((r) => r.method === 'PATCH').length, 0);
});

// ---- character (B12b) ------------------------------------------------------------------

test('profile character: choices are 「默认」 plus the catalog characters; none (no field) without a catalog or characters', () => {
  assert.deepEqual(characterChoices(null, null), []);
  assert.deepEqual(characterChoices(undefined, 'character.male-a'), []);
  assert.deepEqual(characterChoices(FIXTURE_CATALOG.items.filter((i) => i.category !== 'character'), null), [], 'no character in the catalog');
  const choices = characterChoices(FIXTURE_CATALOG.items, null);
  assert.deepEqual(choices[0], { key: null, name: '默认', assetKey: null });
  assert.equal(choices.length, 9);
  assert.deepEqual(choices[1], { key: 'character.male-a', name: '人物 MALE-A', assetKey: 'character.male-a.default' });
  assert.ok(choices.every((c) => c.key === null || c.key.startsWith('character.')), 'apparel and furniture are not characters');
  // Retired characters are offered only to the member already wearing one; an id the catalog lost stays listed.
  const retired = [{ id: 'character.old', category: 'character' as const, name: '旧人物', assetKey: 'character.old.default', retired: true }];
  assert.deepEqual(characterChoices(retired, null), []);
  assert.deepEqual(characterChoices(retired, 'character.old').map((c) => c.key), [null, 'character.old']);
  assert.deepEqual(characterChoices(FIXTURE_CATALOG.items, 'character.gone').at(-1), { key: 'character.gone', name: '现在用的人物', assetKey: null });
});

test('profile character: only a changed character goes into the patch; back to 「默认」 sends null', () => {
  const base = profile({ characterKey: 'character.male-a' });
  assert.equal(draftFromProfile(base).characterKey, 'character.male-a');
  assert.deepEqual(profilePatch(base, draftFromProfile(base)), {});
  assert.deepEqual(profilePatch(base, edit(base, { characterKey: 'character.female-b' })), { characterKey: 'character.female-b' });
  assert.deepEqual(profilePatch(base, edit(base, { characterKey: null })), { characterKey: null });
  assert.equal(isDirty(profile(), edit(profile(), { characterKey: 'character.male-b' })), true);
  assert.equal(canSave({ base, draft: edit(base, { characterKey: null }), saving: false }), true);
});

test('profile character: saving sends just characterKey; a kernel 400 is shown with the shared failure copy and rolled back', async () => {
  const { fx } = await install();
  const base = member('a');
  assert.equal((await submitProfile(update, 'a', base, edit(base, { characterKey: 'character.female-d' }))).kind, 'saved');
  assert.deepEqual(patches(fx).at(-1)?.body, { characterKey: 'character.female-d', revision: 0 });
  assert.equal(member('a').characterKey, 'character.female-d');
  // Not a character (the fake kernel answers like the real one: 400).
  const now = member('a');
  const result = await submitProfile(update, 'a', now, edit(now, { characterKey: 'apparel.top.shirt-red' }));
  assert.equal(result.kind, 'failed');
  assert.equal(member('a'), now, 'rolled back');
  if (result.kind === 'failed') {
    assert.equal(result.error.kind === 'world' ? result.error.status : 0, 400);
    assert.match(describeWorldFailure('updateMemberProfile', result.error).headline, /^保存成员资料失败：/);
  }
});

// ---- member names outside the 3D office (B12b, ruling 28) ---------------------------------------

test('member names: world name with the tool name, else the tool name alone; text form like the 3D lists', async () => {
  await install();
  assert.deepEqual(selectMemberName(store(), 'a', AGENTS), { name: 'Claude Code', tool: null });
  assert.equal(memberNameText(selectMemberName(store(), 'a', AGENTS)), 'Claude Code');
  await update('a', { displayName: '小林' });
  assert.deepEqual(selectMemberName(store(), 'a', AGENTS), { name: '小林', tool: 'Claude Code' });
  assert.equal(memberNameText(selectMemberName(store(), 'a', AGENTS)), '小林（Claude Code）');
  assert.deepEqual(selectMemberName(store(), 'gone', AGENTS), { name: 'gone', tool: null }, 'unknown id: the id');
  await update('b', { displayName: 'Codex' });
  assert.deepEqual(selectMemberName(store(), 'b', AGENTS), { name: 'Codex', tool: null }, 'a world name equal to the tool name shows once');
});

test('profile panel: its own save is not "changed elsewhere"; a change from elsewhere is', async () => {
  await install();
  const base = member('a');
  // The panel's save: the store moves to the saved revision before the panel takes it as its base.
  const pending = submitProfile(update, 'a', base, edit(base, { displayName: '小林' }));
  const result = await pending;
  assert.equal(result.kind, 'saved');
  assert.equal(member('a').revision, base.revision + 1);
  assert.equal(changedElsewhere(base, member('a'), true), false, 'while the panel is still saving: no notice');
  // Once the panel has taken the saved copy as its base, nothing is pending either.
  assert.equal(changedElsewhere(member('a'), member('a')), false);
  // A change made elsewhere while nothing is being saved shows.
  assert.equal(changedElsewhere(base, member('a'), false), true);
});
