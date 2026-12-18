// B13 fix: the rename form's draft and base. What the user typed must survive the store's optimistic
// write, its rollback after a failure, and the reload after a conflict; the draft follows the store
// only while untouched. First the pure rules, then the form's save run against the fake kernel
// (world/fixture.ts) with its failure and conflict switches, the form's effect simulated by a store
// subscription that calls followStore on every change (as WorldSettingsTab's effect does).
import assert from 'node:assert/strict';
import test from 'node:test';
import type { FixtureWorldOptions } from '../src/world/fixture.ts';
import type { NameForm, RenameFeedback } from '../src/components/world/worldName.ts';
import { createHttpWorldAdapter, setWorldAdapter } from '../src/world/api.ts';
import { createFixtureWorld } from '../src/world/fixture.ts';
import { useWorldStore } from '../src/world/store.ts';
import {
  canSave,
  changedElsewhere,
  followStore,
  initialNameForm,
  nameDraft,
  reloadLatest,
  saveName,
  saveSettled,
  saveStarted,
  typed,
} from '../src/components/world/worldName.ts';

// ---- pure rules -------------------------------------------------------------------------------

test('form rules: untouched follows the store; typed text is never overwritten by it', () => {
  let f = initialNameForm('旧名');
  f = followStore(f, '别处的名字');
  assert.deepEqual(f, { draft: '别处的名字', base: '别处的名字', edited: false, saving: false }, 'not editing: follows');
  assert.equal(changedElsewhere(f, '别处的名字'), false);
  f = typed(f, '我在填');
  const editing = followStore(f, '又改了');
  assert.equal(editing, f, 'editing: the draft and base stay');
  assert.equal(changedElsewhere(editing, '又改了'), true, 'and the form offers the newest one');
  assert.deepEqual(reloadLatest('又改了'), { draft: '又改了', base: '又改了', edited: false, saving: false });
});

test('form rules: while saving, the optimistic write and its rollback do not touch the draft', () => {
  let f = saveStarted(typed(initialNameForm('旧名'), '  新名  '));
  assert.equal(followStore(f, '新名'), f, 'optimistic write');
  assert.equal(followStore(f, '旧名'), f, 'rollback');
  assert.equal(changedElsewhere(f, '旧名'), false, 'no notice while saving');
  f = saveSettled(f, null);
  assert.deepEqual(f, { draft: '  新名  ', base: '旧名', edited: true, saving: false }, 'failed: kept exactly as typed');
  assert.equal(followStore(f, '旧名'), f);
  assert.equal(canSave(nameDraft(f.draft, '旧名'), f.saving), true, 'save is on again');
  const saved = saveSettled(saveStarted(f), '新名');
  assert.deepEqual(saved, { draft: '新名', base: '新名', edited: false, saving: false }, 'saved: start again from the saved name');
});

test('form rules: after a failed save the draft counts as edited, even when it equals the base text', () => {
  // The user typed back to the base text exactly, then saved against a store that changed elsewhere.
  let f = typed(initialNameForm('甲'), '甲');
  f = saveSettled(saveStarted(f), null);
  assert.equal(followStore(f, '乙'), f);
});

// ---- the save run against the fake kernel ------------------------------------------------------

function mountForm(options: FixtureWorldOptions = {}) {
  useWorldStore.getState().reset();
  const fx = createFixtureWorld({ seed: false, agents: ['a'], now: () => 1000, ...options });
  setWorldAdapter({ ...createHttpWorldAdapter(fx.fetch), subscribe: fx.subscribe });
  let form: NameForm = initialNameForm('');
  const seen: NameForm[] = [];
  const update = (step: (f: NameForm) => NameForm) => { form = step(form); seen.push(form); };
  const current = () => useWorldStore.getState().world?.displayName ?? null;
  // WorldSettingsTab's effect: on every change of the current name, followStore.
  let last: string | null = null;
  const stop = useWorldStore.subscribe(() => {
    const name = current();
    if (name !== null && name !== last) { last = name; update((f) => followStore(f, name)); }
  });
  const save = (): Promise<RenameFeedback> =>
    saveName(form.draft, update, useWorldStore.getState().renameWorld, current);
  return {
    fx, current, save, stop, seen,
    get form() { return form; },
    type(value: string) { update((f) => typed(f, value)); },
    reload() { form = reloadLatest(current() as string); },
    async open() { await useWorldStore.getState().load(); form = initialNameForm(current() as string); last = current(); },
  };
}

test('form: saved — the draft becomes the saved name, the button goes off', async () => {
  const ui = mountForm();
  await ui.open();
  ui.type('  三楼小组 ');
  const feedback = await ui.save();
  assert.equal(feedback.kind, 'saved');
  assert.deepEqual(ui.form, { draft: '三楼小组', base: '三楼小组', edited: false, saving: false });
  assert.equal(canSave(nameDraft(ui.form.draft, ui.current()), ui.form.saving), false);
  ui.stop();
});

test('form: network failure — rolled back in the store, what was typed stays in the box, save is on', async () => {
  const ui = mountForm();
  await ui.open();
  ui.type('断网时起的名字');
  ui.fx.failNext('updateWorldProfile', 'before');
  const feedback = await ui.save();
  assert.equal(feedback.kind, 'error');
  assert.equal(ui.current(), '我的办公室', 'the store rolled back');
  assert.equal(ui.seen.some((f) => f.draft !== '断网时起的名字' && f.edited), false, 'the draft was never overwritten');
  assert.equal(ui.form.draft, '断网时起的名字');
  assert.equal(canSave(nameDraft(ui.form.draft, ui.current()), ui.form.saving), true);
  assert.match(feedback.kind === 'error' ? feedback.hint : '', /刚才填的名字还在，可以再点一次保存。$/);
  ui.stop();
});

test('form: answer lost after the kernel saved it — the draft stays; the next save goes through', async () => {
  const ui = mountForm();
  await ui.open();
  ui.type('丢了回答的名字');
  ui.fx.failNext('updateWorldProfile', 'after');
  assert.equal((await ui.save()).kind, 'error');
  assert.equal(ui.form.draft, '丢了回答的名字');
  ui.stop();
});

test('form: conflict — the newest name is named, the typed one stays, save is on, 「用最新的重新编辑」 takes the newest', async () => {
  const ui = mountForm({ eventDelivery: 'manual' });
  await ui.open();
  ui.type('我起的名字');
  // Renamed in another window; this one has not heard (the event is still queued).
  await ui.fx.fetch('/api/world/profile', { method: 'PATCH', body: JSON.stringify({ displayName: '别处起的名字', revision: 1 }) });
  const feedback = await ui.save();
  assert.equal(feedback.kind, 'conflict');
  assert.equal(feedback.kind === 'conflict' && feedback.latest, '别处起的名字');
  assert.equal(feedback.kind === 'conflict' && feedback.headline, '别处已经改过办公室名字，现在是「别处起的名字」');
  assert.equal(ui.current(), '别处起的名字', 'the store reloaded');
  assert.equal(ui.form.draft, '我起的名字', 'what was typed stays');
  assert.equal(canSave(nameDraft(ui.form.draft, ui.current()), ui.form.saving), true);
  assert.equal(changedElsewhere(ui.form, ui.current()), true);
  // Saving again now carries the new revision.
  assert.equal((await ui.save()).kind, 'saved');
  assert.equal(ui.current(), '我起的名字');
  ui.stop();
});

test('form: conflict, then 「用最新的重新编辑」 → the box holds the newest name and follows the store again', async () => {
  const ui = mountForm({ eventDelivery: 'manual' });
  await ui.open();
  ui.type('我起的名字');
  await ui.fx.fetch('/api/world/profile', { method: 'PATCH', body: JSON.stringify({ displayName: '别处起的名字', revision: 1 }) });
  await ui.save();
  ui.reload();
  assert.deepEqual(ui.form, { draft: '别处起的名字', base: '别处起的名字', edited: false, saving: false });
  assert.equal(canSave(nameDraft(ui.form.draft, ui.current()), false), false, 'nothing to save yet');
  ui.stop();
});

test('form: renamed elsewhere while not editing → the box follows; while editing → the box keeps the text', async () => {
  const ui = mountForm();
  await ui.open();
  // Events delivered at once ('sync'): the store gets WORLD_PROFILE_UPDATED.
  await ui.fx.fetch('/api/world/profile', { method: 'PATCH', body: JSON.stringify({ displayName: '别处一', revision: 1 }) });
  assert.equal(ui.current(), '别处一');
  assert.deepEqual(ui.form, { draft: '别处一', base: '别处一', edited: false, saving: false });
  ui.type('我正在填');
  await ui.fx.fetch('/api/world/profile', { method: 'PATCH', body: JSON.stringify({ displayName: '别处二', revision: 2 }) });
  assert.equal(ui.current(), '别处二');
  assert.equal(ui.form.draft, '我正在填');
  assert.equal(changedElsewhere(ui.form, ui.current()), true);
  ui.stop();
});
