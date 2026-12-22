// B13: the world's display name — where it is shown (top bar, welcome line), its fallbacks, and the
// rename form's rules and outcomes against the fake kernel (world/fixture.ts) and the world store.
import assert from 'node:assert/strict';
import test from 'node:test';
import { readFileSync, readdirSync, statSync } from 'node:fs';
import type { FixtureWorldOptions } from '../src/world/fixture.ts';
import type { WorldData } from '../src/world/model.ts';
import { createHttpWorldAdapter, setWorldAdapter } from '../src/world/api.ts';
import { createFixtureWorld } from '../src/world/fixture.ts';
import { initialWorldData } from '../src/world/model.ts';
import { useWorldStore } from '../src/world/store.ts';
import {
  WELCOME_FALLBACK,
  WORLD_NAME_FALLBACK,
  WORLD_NAME_MAX,
  canSave,
  nameDraft,
  quarantinedText,
  renameFeedback,
  shownWorldName,
  welcomeHeading,
} from '../src/components/world/worldName.ts';

const store = () => useWorldStore.getState();
const world = (displayName: string) => ({ displayName, revision: 1, updatedAt: 0, economyStartedAt: 0 });
const data = (patch: Partial<WorldData>) => ({ ...initialWorldData(), ...patch });

function install(options: FixtureWorldOptions = {}) {
  store().reset();
  const fx = createFixtureWorld({ seed: false, agents: ['a'], now: () => 1000, ...options });
  setWorldAdapter({ ...createHttpWorldAdapter(fx.fetch), subscribe: fx.subscribe });
  return fx;
}
const renames = (fx: ReturnType<typeof createFixtureWorld>) => fx.requests.filter((r) => r.method === 'PATCH' && r.path === '/api/world/profile');

// ---- what is shown, and the fallbacks --------------------------------------------------------

test('shown name: the fallback is invisible only until the first snapshot settles', () => {
  const idle = shownWorldName(data({ status: 'idle' }), WORLD_NAME_FALLBACK);
  assert.deepEqual(idle, { text: 'AgentFlagship', pending: true, fromWorld: false });
  assert.equal(shownWorldName(data({ status: 'loading' }), WORLD_NAME_FALLBACK).pending, true);
  // A kernel without world routes, and a failed first load: the fallback, shown.
  assert.deepEqual(shownWorldName(data({ status: 'unavailable', error: { kind: 'unavailable', status: 404, message: '' } }), WORLD_NAME_FALLBACK),
    { text: 'AgentFlagship', pending: false, fromWorld: false });
  const failed = data({ status: 'error', error: { kind: 'network', message: 'x' } });
  assert.deepEqual(shownWorldName(failed, WORLD_NAME_FALLBACK), { text: 'AgentFlagship', pending: false, fromWorld: false });
  // Retrying after that failure (status back to 'loading', the error kept): the fallback stays on screen.
  assert.equal(shownWorldName({ ...failed, status: 'loading' }, WORLD_NAME_FALLBACK).pending, false);
});

test('shown name: a loaded world shows its own name, also while it is refreshed', () => {
  assert.deepEqual(shownWorldName(data({ status: 'ready', world: world('三楼小组') }), WORLD_NAME_FALLBACK),
    { text: '三楼小组', pending: false, fromWorld: true });
  assert.equal(shownWorldName(data({ status: 'ready', syncing: true, world: world('三楼小组') }), WORLD_NAME_FALLBACK).text, '三楼小组');
  // A refresh that failed keeps the loaded name (the store keeps 'ready').
  assert.equal(shownWorldName(data({ status: 'ready', world: world('三楼小组'), error: { kind: 'network', message: '' } }), WORLD_NAME_FALLBACK).text, '三楼小组');
});

test('welcome line: reads the world name, the original copy without one', () => {
  assert.equal(WELCOME_FALLBACK, '想让团队做什么？');
  assert.equal(welcomeHeading(shownWorldName(data({ status: 'ready', world: world('三楼小组') }), WELCOME_FALLBACK)), '想让「三楼小组」的团队做什么？');
  for (const status of ['idle', 'loading', 'error', 'unavailable'] as const) {
    assert.equal(welcomeHeading(shownWorldName(data({ status }), WELCOME_FALLBACK)), WELCOME_FALLBACK, status);
  }
});

test('the window title and the product name are not the world name (ruling 28)', () => {
  const src = new URL('../src/', import.meta.url);
  const files: string[] = [];
  const walk = (dir: URL) => {
    for (const name of readdirSync(dir)) {
      const url = new URL(name, dir);
      if (statSync(url).isDirectory()) walk(new URL(name + '/', dir));
      else if (/\.tsx?$/.test(name)) files.push(readFileSync(url, 'utf8'));
    }
  };
  walk(src);
  assert.ok(!files.some((text) => /document\.title\s*=/.test(text)), 'nothing sets document.title');
  const topBar = readFileSync(new URL('../src/components/TopBar.tsx', import.meta.url), 'utf8');
  assert.match(topBar, /alt="AgentFlagship"/, 'the icon keeps the product name');
});

// ---- the form's rules -------------------------------------------------------------------------

test('name draft: trimmed, 1 to 24 characters counted as code points, no line breaks or invisible characters', () => {
  assert.equal(WORLD_NAME_MAX, 24);
  assert.deepEqual(nameDraft('  三楼小组  ', '我的办公室'), { clean: '三楼小组', problem: null, unchanged: false, length: 4 });
  assert.equal(nameDraft('字'.repeat(24), null).clean, '字'.repeat(24));
  assert.equal(nameDraft('😀'.repeat(24), null).problem, null, 'an emoji is one character');
  assert.equal(nameDraft('字'.repeat(25), null).problem, '最多 24 个字');
  assert.equal(nameDraft('', null).problem, '不能为空');
  assert.equal(nameDraft('   ', null).problem, '不能为空');
  assert.equal(nameDraft('上一行\n下一行', null).problem, '不能包含换行或不可见的控制字符');
  assert.equal(nameDraft('零\u200B宽', null).problem, '不能包含换行或不可见的控制字符');
  assert.equal(nameDraft('反\u202E向', null).problem, '不能包含换行或不可见的控制字符');
});

test('save button: off while unchanged (after trimming) or saving; on for anything else', () => {
  assert.equal(canSave(nameDraft('我的办公室', '我的办公室'), false), false);
  assert.equal(canSave(nameDraft('  我的办公室 ', '我的办公室'), false), false);
  assert.equal(canSave(nameDraft('三楼', '我的办公室'), true), false);
  assert.equal(canSave(nameDraft('三楼', '我的办公室'), false), true);
  // An invalid name keeps the button on: pressing it shows why and sends nothing (next test).
  assert.equal(canSave(nameDraft('', '我的办公室'), false), true);
});

// ---- saving, against the fake kernel ----------------------------------------------------------

test('rename: optimistic at once, saved trimmed, top bar and welcome line follow', async () => {
  const fx = install();
  await store().load();
  assert.equal(shownWorldName(store(), WORLD_NAME_FALLBACK).text, '我的办公室');
  const saving = store().renameWorld('  三楼小组  ');
  assert.equal(shownWorldName(store(), WORLD_NAME_FALLBACK).text, '三楼小组', 'optimistic');
  const outcome = await saving;
  assert.deepEqual(outcome, { ok: true });
  assert.deepEqual(renames(fx).map((r) => r.body), [{ displayName: '三楼小组', revision: 1 }]);
  assert.equal(store().world?.displayName, '三楼小组');
  assert.equal(store().world?.revision, 2);
  assert.equal(welcomeHeading(shownWorldName(store(), WELCOME_FALLBACK)), '想让「三楼小组」的团队做什么？');
  assert.deepEqual(renameFeedback(outcome, '三楼小组', store().world?.displayName ?? null), { kind: 'saved', text: '已把办公室名字改为「三楼小组」' });
});

test('rename: names the kernel would refuse are stopped here, nothing is sent, nothing changes', async () => {
  const fx = install();
  await store().load();
  for (const bad of ['', '   ', '字'.repeat(25), '换\n行', '零\u200B宽', '响\u0007铃']) {
    const outcome = await store().renameWorld(bad);
    assert.equal(outcome.ok, false, JSON.stringify(bad));
    assert.equal(!outcome.ok && outcome.error.kind === 'world' && outcome.error.code, 'INVALID_WORLD_PROFILE');
    const feedback = renameFeedback(outcome, bad, store().world?.displayName ?? null);
    assert.equal(feedback.kind, 'error');
    assert.match(feedback.kind === 'error' ? feedback.headline : '', /^修改办公室名字失败：/);
  }
  assert.equal(renames(fx).length, 0);
  assert.equal(store().world?.displayName, '我的办公室');
});

test('rename: changed elsewhere first → conflict, the newest name is loaded and named, the draft is kept', async () => {
  const fx = install({ eventDelivery: 'manual' });
  await store().load();
  // Another window renames it; this window has not heard about it (the event is still queued).
  const other = await fx.fetch('/api/world/profile', { method: 'PATCH', body: JSON.stringify({ displayName: '别处起的名字', revision: 1 }) });
  assert.equal(other.status, 200);
  assert.equal(store().world?.displayName, '我的办公室');
  const outcome = await store().renameWorld('我起的名字');
  assert.equal(outcome.ok, false);
  assert.equal(!outcome.ok && outcome.conflict, true);
  assert.equal(!outcome.ok && outcome.draft, '我起的名字', 'what was typed comes back');
  assert.equal(store().world?.displayName, '别处起的名字', 'the newest snapshot was fetched');
  assert.equal(shownWorldName(store(), WORLD_NAME_FALLBACK).text, '别处起的名字');
  const feedback = renameFeedback(outcome, '我起的名字', store().world?.displayName ?? null);
  assert.equal(feedback.kind, 'conflict');
  assert.equal(feedback.kind === 'conflict' && feedback.headline, '别处已经改过办公室名字，现在是「别处起的名字」');
  assert.equal(feedback.kind === 'conflict' && feedback.hint, '你填的名字还在，可以直接再保存一次；也可以用最新的重新编辑。');
  // Saving again now carries the new revision and goes through.
  assert.deepEqual(await store().renameWorld('我起的名字'), { ok: true });
  assert.equal(store().world?.displayName, '我起的名字');
});

test('rename: the network drops → rolled back to the old name, with the shared failure copy', async () => {
  const fx = install();
  await store().load();
  fx.failNext('updateWorldProfile', 'before');
  const saving = store().renameWorld('断网时起的名字');
  assert.equal(store().world?.displayName, '断网时起的名字', 'optimistic first');
  const outcome = await saving;
  assert.equal(outcome.ok, false);
  assert.equal(!outcome.ok && outcome.conflict, false);
  assert.equal(store().world?.displayName, '我的办公室', 'rolled back');
  assert.equal(shownWorldName(store(), WORLD_NAME_FALLBACK).text, '我的办公室');
  const feedback = renameFeedback(outcome, '断网时起的名字', store().world?.displayName ?? null);
  assert.equal(feedback.kind, 'error');
  assert.match(feedback.kind === 'error' ? feedback.headline : '', /^修改办公室名字失败：/);
  assert.ok(feedback.kind === 'error' && feedback.hint.length > 0);
});

test('rename: the kernel refuses (400) → rolled back, the kernel reason in the copy', async () => {
  install();
  await store().load();
  const api = createHttpWorldAdapter(async () => Response.json({ error: '名字里有不允许的字', code: 'INVALID_WORLD_PROFILE' }, { status: 400 }));
  const real = createFixtureWorld({ seed: false, agents: ['a'] });
  setWorldAdapter({ ...createHttpWorldAdapter(real.fetch), updateWorldProfile: api.updateWorldProfile });
  const outcome = await store().renameWorld('看着没问题');
  assert.equal(store().world?.displayName, '我的办公室');
  const feedback = renameFeedback(outcome, '看着没问题', '我的办公室');
  assert.equal(feedback.kind === 'error' && feedback.headline, '修改办公室名字失败：办公室名字不符合要求：名字里有不允许的字');
});

// ---- mounted once ----------------------------------------------------------------------------

test('useWorldSync is mounted in exactly one place: App.tsx', () => {
  const src = new URL('../src/', import.meta.url);
  const callers: string[] = [];
  const walk = (dir: URL, rel: string) => {
    for (const name of readdirSync(dir)) {
      const url = new URL(name, dir);
      if (statSync(url).isDirectory()) walk(new URL(name + '/', dir), rel + name + '/');
      else if (/\.tsx?$/.test(name) && /\buseWorldSync\(\)/.test(readFileSync(url, 'utf8').replace(/\/\/.*$/gm, ''))) callers.push(rel + name);
    }
  };
  walk(src, '');
  // hooks.ts defines it (export function useWorldSync(): void), App.tsx calls it.
  assert.deepEqual(callers.filter((f) => f !== 'world/hooks.ts'), ['App.tsx']);
  const app = readFileSync(new URL('App.tsx', src), 'utf8');
  assert.equal(app.match(/^\s*useWorldSync\(\);/gm)?.length, 1);
});

test('settings: records an upgrade set aside are told in words, and only when there are some', () => {
  assert.equal(quarantinedText(3), '升级存档时，有 3 条对不上账的物品或装备记录被单独收了起来：没有删除，也不影响钱包和别的东西。');
  const tab = readFileSync(new URL('../src/components/world/WorldSettingsTab.tsx', import.meta.url), 'utf8');
  assert.match(tab, /\{quarantined > 0 && \(\s*<p [^>]*data-testid="world-settings-quarantined">\{quarantinedText\(quarantined\)\}<\/p>/);
});
