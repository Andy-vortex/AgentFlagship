// The 「小习惯」 field of the member profile form through its seam (components/world/habitSeam.ts), with habits in memory;
// the first test is about the real ones, the 3D office's.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test, { afterEach } from 'node:test';
import type { WorldMemberProfile } from '@agent-office/shared';
import { HABITS } from '../src/office3d/logic/habits.ts';
import { OFFICE_HABITS, habitChoices, habitSource, setHabitSource, type HabitSource } from '../src/components/world/habitSeam.ts';
import { canSave, draftFromProfile, profilePatch, submitProfile } from '../src/components/world/memberProfileForm.ts';

const profile = (over: Partial<WorldMemberProfile> = {}): WorldMemberProfile => ({
  agentId: 'a', displayName: null, characterKey: null, tonePreset: 'default', toneText: '', catchphrase: '',
  equipment: {}, revision: 0, updatedAt: null, known: true, ...over,
});

/** Habits kept in memory, by profile. */
function memoryHabits() {
  const kept = new Map<string, string>();
  const habits = [{ id: 'coffee', label: '咖啡控', about: '歇着时多半去接咖啡' }, { id: 'plants', label: '绿植控', about: '路过就给绿植浇点水' }];
  const source: HabitSource = {
    habits,
    habitOf: (_id, text) => (text ? habits.find((h) => h.label === text)?.id ?? 'coffee' : 'plants'),
    textOf: (p) => kept.get(p.agentId) ?? '',
    patchOf: (habit) => ({ habit }) as object,
  };
  return { kept, source };
}
afterEach(() => setHabitSource(OFFICE_HABITS));

test('the form is connected to the habits of the 3D office: every one can be chosen, read from the profile and saved as its text', () => {
  const source = habitSource()!;
  assert.equal(!!source, true, 'connected');
  assert.deepEqual(habitChoices(source, 'a', '').map((c) => c.text), ['', ...HABITS.map((h) => h.label)]);
  const base = profile({ habit: '串门王' });
  assert.equal(draftFromProfile(base).habit, '串门王');
  assert.deepEqual(profilePatch(base, { ...draftFromProfile(base), habit: '咖啡控' }), { habit: '咖啡控' });
});

test('without a source nothing of it shows or is saved', () => {
  setHabitSource(null);
  assert.equal(habitSource(), null);
  assert.equal('habit' in draftFromProfile(profile()), false);
  assert.deepEqual(profilePatch(profile(), { ...draftFromProfile(profile()), habit: '咖啡控' }), {});
  const panel = readFileSync(new URL('../src/components/world/MemberProfilePanel.tsx', import.meta.url), 'utf8');
  assert.match(panel, /\{habits && base && \(\s*<HabitPicker /);
});

test('the choices: the default says which habit it is, own words say what they count as, then each habit with its line', () => {
  const { source } = memoryHabits();
  const names = (saved: string) => habitChoices(source, 'a', saved).map((c) => [c.text, c.name]);
  assert.deepEqual(names(''), [['', '不指定'], ['咖啡控', '咖啡控'], ['绿植控', '绿植控']]);
  assert.deepEqual(names('咖啡控'), names(''));
  assert.deepEqual(names('爱喝茶')[1], ['爱喝茶', '爱喝茶'], 'the user\'s own words stay a choice');
  const [byDefault, own] = habitChoices(source, 'a', '爱喝茶');
  assert.match(byDefault.hint, /「绿植控」/);
  assert.match(own.hint, /「咖啡控」/);
});

test('a choice is an edit of the form like any other: saved with it, only when changed, and the empty one takes it back', async () => {
  const { source, kept } = memoryHabits();
  setHabitSource(source);
  const base = profile();
  const draft = { ...draftFromProfile(base), habit: '咖啡控' };
  assert.equal(draftFromProfile(base).habit, '');
  assert.equal(canSave({ base, draft: draftFromProfile(base), saving: false }), false);
  assert.equal(canSave({ base, draft, saving: false }), true);
  const sent: object[] = [];
  const update = async (agentId: string, patch: object) => { sent.push(patch); kept.set(agentId, (patch as { habit: string }).habit); return { ok: true, value: base } as never; };
  assert.deepEqual(await submitProfile(update, 'a', base, draft), { kind: 'saved' });
  assert.deepEqual(sent, [{ habit: '咖啡控' }]);
  assert.equal(draftFromProfile(base).habit, '咖啡控');
  assert.deepEqual(profilePatch(base, { ...draft, habit: '' }), { habit: '' });
  assert.deepEqual(profilePatch(base, draft), {});
});

test('the field works by keyboard and is not told by colour: native radio buttons of one group, with a legend', () => {
  const picker = readFileSync(new URL('../src/components/world/HabitPicker.tsx', import.meta.url), 'utf8');
  assert.match(picker, /<legend[^>]*>小习惯<\/legend>/);
  assert.match(picker, /type="radio" name="profile-habit"/);
  assert.match(picker, /不影响分工和干活/);
  assert.doesNotMatch(picker, /sr-only|appearance-none/, 'the buttons themselves are seen');
});
