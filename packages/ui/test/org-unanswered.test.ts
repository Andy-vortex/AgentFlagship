// Block R9-R4: a write of the organization that gets no answer is neither "saved" nor "not saved" until it was read again.
// Every way to write is here: a save, a save after confirming findings, an import, switching the limits on and off (both
// ways), damaged data. The real settings page on the small page of fixtures/miniPage.ts, over a service that keeps what it is
// sent; in a browser: scripts/verify-org-browser.py.
import assert from 'node:assert/strict';
import { join } from 'node:path';
import { after, afterEach, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import React from 'react';
import type { OrgCheckResponse, OrgDiagnostic, OrgImportChange, OrgSnapshot } from '@agent-office/shared';
import { PageElement, PageEvent, User, openMiniPage, settle } from './fixtures/miniPage.ts';
import { VERSION_LIMIT_MS } from '../src/api/session.ts';
import { contentsOf, importedPart, isImported, storedPart } from '../src/org/contents.ts';
import { draftOf, patchPosition, requestOf } from '../src/components/org/orgDraft.ts';

const root = fileURLToPath(new URL('../', import.meta.url));
const { createServer } = await import(pathToFileURL(join(root, 'node_modules/vite/dist/node/index.js')).href);
const vite = await createServer({
  root, configFile: false, logLevel: 'error', esbuild: { jsx: 'automatic' },
  server: { middlewareMode: true, hmr: false, watch: null }, optimizeDeps: { noDiscovery: true, include: [] },
});
const { window, document } = openMiniPage();
const proto = PageElement.prototype;
let clock = 1000;
const frames: (() => void)[] = [];
performance.now = () => clock;
Object.assign(window, { setInterval, clearInterval, setTimeout, clearTimeout });
Object.assign(globalThis, {
  requestAnimationFrame: (run: () => void) => frames.push(run),
  cancelAnimationFrame() {},
});
Object.assign(document.documentElement, { dataset: {}, classList: { toggle() {} } });
class Observer { observe() {} unobserve() {} disconnect() {} }
Object.assign(globalThis, { ResizeObserver: Observer, MutationObserver: Observer });
const box = (left: number, top: number, width: number, height: number) =>
  ({ x: left, y: top, left, top, width, height, right: left + width, bottom: top + height });
function boxOf(el: PageElement) {
  if (el.getAttribute('data-testid') === 'org-enforce-confirm' || el.getAttribute('data-testid') === 'org-import-confirm') return box(300, 300, 100, 30);
  if (el.hasAttribute('data-focus-place')) return box(0, 0, 500, 400);
  return box(10, 10, 80, 30);
}
proto.getBoundingClientRect = function (this: PageElement) { return boxOf(this); };
for (const [name, size] of [['offsetWidth', 'width'], ['offsetHeight', 'height']] as const) {
  Object.defineProperty(proto, name, { configurable: true, get(this: PageElement) { return boxOf(this)[size]; } });
}
Object.defineProperty(proto, 'parentElement', {
  configurable: true,
  get(this: PageElement) { return this.parentNode instanceof PageElement ? this.parentNode : null; },
});
Object.assign(document, {
  elementFromPoint(x: number, y: number) {
    const btn = document.querySelector('[data-testid="org-enforce-confirm"]') ?? document.querySelector('[data-testid="org-import-confirm"]');
    if (btn && x >= 300 && x <= 400 && y >= 300 && y <= 330) return btn.hasAttribute('disabled') ? (btn.closest('[data-focus-place]') ?? document.body) : btn;
    return document.querySelector('[data-focus-place]') ?? document.body;
  },
});
const frame = (ms = 16) => { clock += ms; for (const run of frames.splice(0)) run(); };
const step = async () => { frame(16); await settle(); frame(16); };

const { createRoot } = await import('react-dom/client');
const { SEEN } = await vite.ssrLoadModule('/src/components/pressOrigin.ts');
await vite.ssrLoadModule('/src/components/heldKeys.ts');
const { useOrgStore } = await vite.ssrLoadModule('/src/org/store.ts');
const { ORG_LIMIT_MS, createHttpOrgAdapter, orgClock, setOrgAdapter } = await vite.ssrLoadModule('/src/org/api.ts');
const { createFakeOrg } = await vite.ssrLoadModule('/src/org/fakeServer.ts');
const { OrgSettingsTab } = await vite.ssrLoadModule('/src/components/org/OrgSettingsTab.tsx');

const container = document.createElement('div');
document.body.appendChild(container);
const app = createRoot(container as unknown as Element);
const user = new User(step);
const find = (id: string): PageElement | undefined => document.querySelector(`[data-testid="${id}"]`) ?? undefined;
const at = (id: string): PageElement => { const el = find(id); assert.equal(!!el, true, id); return el!; };
/** Compared as this and never as the element: a failure would write out the whole page. */
const shown = (id: string): boolean => !!find(id);
const words = (id: string) => find(id)?.textContent ?? '';
const calm = async () => { for (let i = 0; i < 5; i++) await step(); };
const press = async (id: string) => {
  if (id === 'org-enforce-confirm' || id === 'org-import-confirm') {
    const btn = at(id);
    frame(16);
    frame(16);
    frame(SEEN + 20);
    document.body.dispatchEvent(new PageEvent('pointermove', { pointerType: 'mouse', clientX: 10, clientY: 10, screenX: 10, screenY: 10, buttons: 0 }));
    btn.dispatchEvent(new PageEvent('pointermove', { pointerType: 'mouse', clientX: 350, clientY: 315, screenX: 350, screenY: 315, buttons: 0 }));
    btn.dispatchEvent(new PageEvent('pointerdown', { button: 0, pointerType: 'mouse', clientX: 350, clientY: 315, screenX: 350, screenY: 315, buttons: 1 }));
    btn.dispatchEvent(new PageEvent('pointerup', { button: 0, pointerType: 'mouse', clientX: 350, clientY: 315, screenX: 350, screenY: 315, buttons: 0 }));
    if (!btn.hasAttribute('disabled')) btn.dispatchEvent(new PageEvent('click', { detail: 1, button: 0, clientX: 350, clientY: 315 }));
  } else {
    await user.mouse(at(id));
  }
  await calm();
};

type Answer = () => Promise<Response>;
const lost = (name: string): Answer => () => Promise.reject(Object.assign(new Error('x'), { name }));
const json = (status: number, body: unknown) => new Response(JSON.stringify(body), { status });
const refuse = (status: number, body: object): Answer => () => Promise.resolve(json(status, body));
const NO_ANSWER: readonly [string, Answer][] = [
  ['no connection', lost('TypeError')], ['too late', lost('TimeoutError')], ['broken off', lost('AbortError')],
  ['a yes that cannot be read', () => Promise.resolve(new Response('{"revi', { status: 200 }))],
];

/** `arrives`: whether the service stores what it is sent; `answer`: what comes back instead of its own answer. */
let arrives: boolean;
let answer: Answer | null;
let read: Answer | null;
let sent: string[];
let bodies: string[];
let service: ReturnType<typeof createFakeOrg>;
let check: OrgCheckResponse;
let imported: OrgSnapshot | null;
let shift: Partial<OrgSnapshot>;
const now = (): OrgSnapshot => ({ ...(imported ?? service.snapshot()), ...shift });

const adapter = (over: (path: string, init?: RequestInit) => Promise<Response> | null = () => null, enforceable = true) => createHttpOrgAdapter(async (path: string, init?: RequestInit) => {
  const own = over(path, init);
  if (own) return own;
  const method = init?.method ?? 'GET';
  if (path === '/api/org' && method === 'GET') return read ? read() : json(200, now());
  if (path === '/api/org/check') return json(200, check);
  if (method === 'GET') return service.fetch(path, init);
  sent.push(`${method} ${path}`);
  bodies.push(String(init?.body));
  if (!arrives) return answer!();
  if (path === '/api/org/import') {
    const done: OrgSnapshot = { ...service.snapshot(), enforced: false, revision: now().revision + 1 };
    imported = done;
    check = { ...check, revision: done.revision, changes: [] };
    return answer ? answer() : json(200, imported);
  }
  if (path === '/api/org/switch-off') shift = { enforced: false, revision: now().revision + 1 };
  const own2 = path === '/api/org/switch-off' ? new Response(null, { status: 204 }) : await service.fetch(path, init);
  return answer ? answer() : own2;
}, enforceable);

/** `enforceable`: else a save asks at once whether to switch the limits on, which is another sentence. */
async function open({ on = false, enforceable = on }: { on?: boolean; enforceable?: boolean } = {}) {
  app.render(null);
  await settle();
  service = createFakeOrg({ mode: 'demo', now: () => 5 });
  const org = service.snapshot();
  if (on) await service.fetch('/api/org', { method: 'PUT', body: JSON.stringify({ ...requestOf(draftOf(org), true), acknowledge: org.diagnostics.map((d: OrgDiagnostic) => d.code) }) });
  [arrives, answer, read, sent, bodies, imported, shift] = [true, null, null, [], [], null, {}];
  check = {
    revision: service.snapshot().revision, diagnostics: [], pay: [],
    changes: [{ subject: 'department', change: 'added', id: 'dept_1', name: '一部', fields: [{ field: 'name', before: null, after: '一部', wider: false }] }],
  };
  useOrgStore.getState().reset();
  setOrgAdapter(adapter(undefined, enforceable));
  app.render(React.createElement(OrgSettingsTab));
  await calm();
  // The draft of the last one outlives its page.
  if (find('org-discard')) await press('org-discard');
  assert.equal(service.snapshot().enforced, on);
}
/** Any edit will do: a rule of the company. */
async function edit() {
  const box = at('org-rule-reviewerOutranks') as PageElement & { checked?: boolean; type?: string };
  Object.assign(box, { type: 'checkbox', checked: !box.checked });
  box.dispatchEvent(new PageEvent('click'));
  await calm();
}
async function choose() {
  const input = at('org-import-file') as PageElement & { files?: File[]; type?: string };
  Object.assign(input, { type: 'file', files: [new File(['{}'], 'x.json')] });
  input.dispatchEvent(new PageEvent('change'));
  await calm();
}
after(async () => { app.unmount(); await settle(); await vite.close(); });
afterEach(async () => { app.render(null); await settle(); });

const GOOD = /已保存|已导入/;

test('the answers there are: a yes says saved, a refusal says not saved with its reason, and nothing is read again for either', async () => {
  await open();
  await edit();
  await press('org-save');
  assert.match(words('org-save-bar'), /^已保存/);
  assert.doesNotMatch(words('org-save-bar'), /没有收到答复/);
  await open();
  await edit();
  [arrives, answer] = [false, refuse(500, { error: '坏了' })];
  await press('org-save');
  assert.match(words('org-save-error'), /保存组织架构失败：坏了/);
  assert.equal(shown('org-doubt'), false);
  assert.equal(sent.length, 1);
});

for (const [what, none] of NO_ANSWER) {
  test(`a save, ${what}: what is read then decides, and nothing is sent twice`, async () => {
    // It had arrived.
    await open();
    await edit();
    answer = none;
    await press('org-save');
    assert.equal(words('org-save-bar'), '已保存。刚才没有收到答复，重新读过，确实存上了。');
    assert.equal(shown('org-save'), false, 'nothing is left to save');
    assert.equal(shown('org-elsewhere'), false);
    // It had not.
    await open();
    await edit();
    [arrives, answer] = [false, none];
    await press('org-save');
    assert.match(words('org-doubt'), /^没有保存：刚刚重新读过，存着的还是原来的。原因：[^。]+。你的改动还在。可以再按一次保存。$/);
    assert.doesNotMatch(words('org-save-bar'), GOOD);
    assert.equal(at('org-doubt').querySelectorAll('svg').length, 1, 'a sign beside the words');
    // Nobody can tell.
    await open();
    await edit();
    [answer, read] = [none, lost('TypeError')];
    await press('org-save');
    assert.match(words('org-doubt'), /^不知道有没有存上：没有收到答复，重新读也没有读到。原因：[^。]+。你的改动还在。先点“重新读取”，看清楚了再决定；程序不会自己再发一次。/);
    assert.doesNotMatch(words('org-save-bar'), /已保存|没有保存|失败/);
    assert.ok(at('org-save').hasAttribute('disabled'), 'not again before it is known');
    await press('org-doubt-read');
    assert.match(words('org-doubt'), /又读了一次，还是没有读到/);
    read = null;
    await press('org-doubt-read');
    assert.equal(words('org-save-bar'), '已保存。刚才没有收到答复，重新读过，确实存上了。');
    assert.deepEqual(sent, ['PUT /api/org']);
  });
}

test('somebody else saved meanwhile: it says that this is not what is stored, and leaves the choice', async () => {
  await open();
  await edit();
  [arrives, answer] = [false, lost('TypeError')];
  shift = { revision: now().revision + 1 };
  await press('org-save');
  assert.match(words('org-doubt'), /^你的这一版现在不在里面：.*已经在别处被改过。.*请在页面上方选一个办法。$/);
  assert.ok(shown('org-elsewhere'));
  assert.doesNotMatch(words('org-doubt'), /没有保存|不知道/);
});

test('it was stored, and somebody else saved after it: the page says what of it is there', async () => {
  const ghost = { agentId: 'ghost', positionId: null, departmentId: null, reportsTo: 'claude', personalDuty: '', limits: {} };
  for (const [name, other, says] of [
    ['beside it', (o: OrgSnapshot) => ({ positions: o.positions.map((p, i) => (i ? p : { ...p, name: '别处改的' })) }), /^你这次的改动在里面，别的地方又被别处改了：刚刚重新读过。原因：连不上本地服务。在页面上方选「看最新的，放弃我的改动」就行，这次存上的不会丢。$/],
    ['a member', (o: OrgSnapshot) => ({ members: [...o.members, { ...ghost, positionName: null, rank: null, badge: null, badgeShape: null, departmentName: null, known: false, createdAt: 1, updatedAt: 1 }] }), /^你这次的改动在里面/],
    ['over half of it', (o: OrgSnapshot) => ({ rules: { ...o.rules, reviewerOutranks: !o.rules.reviewerOutranks } }), /^你这次的改动只有一部分在里面：.*你的改动还在。请在页面上方选一个办法。$/],
    ['over all of it', (o: OrgSnapshot) => ({ rules: { reviewerOutranks: !o.rules.reviewerOutranks, subtreeDispatch: !o.rules.subtreeDispatch } }), /^你的这一版现在不在里面：/],
  ] as const) {
    await open();
    await edit();
    await press('org-rule-subtreeDispatch');
    const box = at('org-rule-subtreeDispatch') as PageElement & { checked?: boolean; type?: string };
    Object.assign(box, { type: 'checkbox', checked: !service.snapshot().rules.subtreeDispatch });
    box.dispatchEvent(new PageEvent('click'));
    await calm();
    answer = lost('TypeError');
    read = () => { const o = service.snapshot(); return Promise.resolve(json(200, { ...o, ...other(o), revision: o.revision + 1 })); };
    await press('org-save');
    assert.match(words('org-doubt'), says, name);
    assert.ok(shown('org-elsewhere'));
    assert.equal(sent.length, 1);
  }
});

test('an import was stored, and somebody else saved after it: the same', async () => {
  const field = (name: string, id = 'dept_1'): OrgImportChange => ({ subject: 'department', change: 'added', id, name: '一部', fields: [{ field: name as 'name', before: null, after: '一部', wider: false }] });
  for (const [first, left, says] of [
    [[field('name')], [field('name', 'dept_2')], /^文件要改的都在里面，别的地方又被别处改了：刚刚重新读过。原因：连不上本地服务。不用再导入一次/],
    [[field('name'), field('name', 'dept_2')], [field('name', 'dept_2')], /^文件要改的只有一部分在里面：.*请再核对一遍再导入。$/],
    [[field('name')], [field('name')], /^文件里的内容现在不在里面：/],
  ] as const) {
    await open();
    check = { ...check, changes: [...first] };
    await choose();
    answer = () => { check = { ...check, changes: [...left] }; shift = { revision: now().revision + 1 }; return lost('TypeError')(); };
    await press('org-import-confirm');
    assert.match(words('org-import-problem'), says);
    assert.equal(sent.length, 1);
  }
});

test('an import that cannot be checked is not known, neither when it is read nor when the kernel tells of a change', async () => {
  await open();
  await choose();
  const over = adapter((path) => (path === '/api/org/check' && sent.length ? lost('TypeError')() : null));
  setOrgAdapter(over);
  answer = lost('TypeError');
  await press('org-import-confirm');
  assert.match(words('org-import-problem'), /^不知道有没有导入：/);
  assert.equal(shown('org-import-confirm'), false, 'not again before it is known');
  useOrgStore.getState().receive({ ...now(), revision: now().revision + 1 });
  await calm();
  assert.match(words('org-import-problem'), /^不知道有没有导入：/);
  setOrgAdapter(adapter());
  await press('org-import-read');
  assert.match(words('org-save-bar'), /^已导入。/);
  assert.equal(sent.length, 1);
});

/** Reads that left before a write, `count` one after the other, and answer when they are let go: with what was so then. */
function oldReads(count: number, fresh: () => Response) {
  const held: ((res: Response) => void)[] = [];
  let left = count;
  const get = () => (left-- > 0 ? new Promise<Response>((done) => { held.push(done); }) : Promise.resolve(fresh()));
  return { get, release: async (res: () => Response) => { for (let i = 0; i < count; i++) { held[i](res()); await calm(); } } };
}
const DAMAGED = () => json(409, { error: '读不出来', code: 'ORG_UNREADABLE', limits: 'on' });

test('a read that left before the write never has the last word', async () => {
  for (const count of [1, 2]) {
    // Whoever asked first asks once more as soon as that is over.
    const ask = () => { const first = useOrgStore.getState().load(); if (count > 1) void first.then(() => useOrgStore.getState().load()); };
    await open();
    await edit();
    const save = oldReads(count, () => json(200, now()));
    read = save.get;
    ask();
    answer = lost('TypeError');
    await press('org-save');
    await save.release(DAMAGED);
    assert.equal(shown('org-unreadable'), false, `a save, ${count}`);
    assert.match(words('org-save-bar'), /^已保存。刚才没有收到答复/);

    await open({ on: true });
    let limits = 'on';
    const off = oldReads(count, () => json(409, { error: '读不出来', code: 'ORG_UNREADABLE', limits }));
    let old = false;
    setOrgAdapter(adapter((_path, init) => {
      if (init?.method === 'POST') { limits = 'off'; return Promise.resolve(new Response(null, { status: 204 })); }
      return old ? off.get() : Promise.resolve(DAMAGED());
    }));
    await useOrgStore.getState().load();
    await calm();
    old = true;
    ask();
    await press('org-unreadable-off');
    await press('org-enforce-confirm');
    await off.release(DAMAGED);
    assert.match(words('org-unreadable-limits'), /^限制没有生效/, `switched off, ${count}`);
    assert.equal(shown('org-switch-problem'), false);
  }
});

test('it comes through late: the page follows, also from "not saved", and what was typed since stays', async () => {
  for (const unread of [false, true]) {
    await open();
    await edit();
    [arrives, answer, read] = [false, lost('TimeoutError'), unread ? lost('TypeError') : null];
    await press('org-save');
    assert.match(words('org-doubt'), unread ? /^不知道/ : /^没有保存/);
    if (unread) await press('org-rule-subtreeDispatch').then(edit).then(edit);
    const late = { ...now(), rules: JSON.parse(bodies[0]).rules, revision: now().revision + 1 };
    useOrgStore.getState().receive(late);
    await calm();
    assert.equal(shown('org-doubt'), false);
    assert.match(words('org-save-bar'), /^已保存。/);
  }
});

test('told by the kernel meanwhile, though neither the answer nor the read came: the page knows, whoever saved', async () => {
  for (const [own, says] of [[true, /^已保存。刚才没有收到答复/], [false, /^你的这一版现在不在里面/]] as const) {
    await open();
    await edit();
    read = lost('TypeError');
    answer = () => {
      const org = now();
      useOrgStore.getState().receive(own ? org : { ...org, rules: { ...org.rules, reviewerOutranks: !org.rules.reviewerOutranks }, positions: org.positions.map((p, i) => (i ? p : { ...p, name: '别处改的' })) });
      return lost('TypeError')();
    };
    await press('org-save');
    assert.match(own ? words('org-save-bar') : words('org-doubt'), says);
    assert.equal(sent.length, 1);
  }
});

test('closed while it is on its way and opened again: what became of it is there', async () => {
  for (const [stored, says] of [[true, /^已保存。刚才没有收到答复/], [false, /^没有保存：/], [null, /^不知道有没有存上/]] as const) {
    await open();
    await edit();
    let fail = () => {};
    const wait = new Promise<void>((done) => { fail = done; });
    [arrives, answer] = [stored !== false, async () => { await wait; throw new TypeError('x'); }];
    if (stored === null) read = lost('TypeError');
    await press('org-save');
    assert.equal(words('org-save'), '正在保存…');
    app.render(null);
    await calm();
    fail();
    await calm();
    app.render(React.createElement(OrgSettingsTab));
    await calm();
    assert.match(words('org-save-bar'), says);
    assert.equal(sent.length, 1);
  }
});

test('while one is on its way there is no second one, from any button', async () => {
  await open();
  await edit();
  let go = () => {};
  const wait = new Promise<void>((done) => { go = done; });
  [arrives, answer] = [false, async () => { await wait; throw new TypeError('x'); }];
  await press('org-save');
  await press('org-save');
  assert.deepEqual(await useOrgStore.getState().save(requestOf(draftOf(now()), false)), { ok: false, reason: 'busy' });
  assert.deepEqual(await useOrgStore.getState().importFile(1, '{}', []), { ok: false, reason: 'busy' });
  assert.notEqual(await useOrgStore.getState().switchOff(), null);
  assert.ok(at('org-import').hasAttribute('disabled'));
  assert.ok(at('org-enforce-toggle').hasAttribute('disabled'));
  assert.equal(sent.length, 1);
  go();
  await calm();
  assert.match(words('org-doubt'), /^没有保存/);
});

test('findings confirmed one by one: the second try without an answer goes the same way', async () => {
  for (const [stored, says] of [[true, /^已保存。刚才没有收到答复/], [false, /^没有保存：刚刚重新读过/]] as const) {
    await open({ on: true });
    await edit();
    const finding = { code: 'NO_REVIEWER_PATH', severity: 'error', message: '没有成员能复核。', digest: 'd1' };
    let tries = 0;
    setOrgAdapter(adapter((_path, init) => {
      if (init?.method !== 'PUT' || ++tries > 1) return null;
      return Promise.resolve(json(409, { error: 'x', code: 'ORG_NOT_READY', diagnostics: [finding] }));
    }));
    [arrives, answer] = [stored, lost('TimeoutError')];
    await press('org-save');
    const box = at('org-ack-NO_REVIEWER_PATH') as PageElement & { checked?: boolean; type?: string };
    Object.assign(box, { type: 'checkbox', checked: true });
    box.dispatchEvent(new PageEvent('click'));
    await calm();
    await press('org-enforce-confirm');
    assert.deepEqual(JSON.parse(bodies[0]).acknowledge, [{ code: 'NO_REVIEWER_PATH', digest: 'd1' }]);
    assert.equal(shown('org-enforce-dialog'), false);
    assert.match(words(stored ? 'org-save-bar' : 'org-doubt'), says);
    assert.deepEqual([tries, sent.length], [2, 1]);
  }
});

test('an import: stored, not stored, nobody knows; the dialog says which and offers to read again', async () => {
  await open();
  await choose();
  answer = lost('TimeoutError');
  await press('org-import-confirm');
  assert.equal(shown('org-import-dialog'), false);
  assert.equal(words('org-save-bar'), '已导入。职位限制：未生效。刚才没有收到答复，重新读过，确实存上了。');

  await open();
  await choose();
  [arrives, answer] = [false, lost('TypeError')];
  await press('org-import-confirm');
  assert.match(words('org-import-problem'), /^没有导入：刚刚重新读过，存着的还是原来的。原因：连不上本地服务。/);
  assert.doesNotMatch(words('org-import-problem'), GOOD);
  assert.ok(shown('org-import-confirm'));

  await open();
  await choose();
  [answer, read] = [lost('TypeError'), lost('TypeError')];
  await press('org-import-confirm');
  assert.match(words('org-import-problem'), /^不知道有没有导入：/);
  assert.equal(shown('org-import-confirm'), false, 'not again before it is known');
  read = null;
  await press('org-import-read');
  assert.equal(shown('org-import-dialog'), false);
  assert.match(words('org-save-bar'), /^已导入。.*确实存上了。$/);
  assert.deepEqual(sent, ['POST /api/org/import']);
});

test('an import that would only have switched the limits off is not taken for done while they are on', async () => {
  await open({ on: true });
  check = { ...check, changes: [] };
  await choose();
  [arrives, answer] = [false, lost('TypeError')];
  await press('org-import-confirm');
  assert.match(words('org-import-problem'), /^没有导入：/);
});

test('switching the limits on and off: what is read decides there too', async () => {
  for (const on of [true, false]) {
    for (const stored of [true, false]) {
      await open({ on, enforceable: true });
      [arrives, answer] = [stored, lost('TimeoutError')];
      await press('org-enforce-toggle');
      for (const box of document.documentElement.querySelectorAll('input').filter((i) => /^org-ack-/.test(i.getAttribute('data-testid') ?? '')) as (PageElement & { checked?: boolean; type?: string })[]) {
        Object.assign(box, { type: 'checkbox', checked: true });
        box.dispatchEvent(new PageEvent('click'));
        await settle();
      }
      await press('org-enforce-confirm');
      assert.equal(shown('org-doubt'), false, 'told once');
      assert.match(words('org-switch-problem'), stored ? /没有当场确认；刚刚重新读过/ : on ? /^没有关掉：/ : /^没有生效：/);
      assert.equal(at('org-enforcement').getAttribute('data-enforced'), String(stored ? !on : on));
      assert.deepEqual(sent, ['PUT /api/org']);
    }
  }
});

test('the way off for damaged data: no answer, and what is read decides', async () => {
  for (const stored of [true, false]) {
    await open({ on: true });
    let limits = 'on';
    setOrgAdapter(adapter((_path, init) => {
      if (init?.method !== 'POST') return Promise.resolve(json(409, { error: '读不出来', code: 'ORG_UNREADABLE', limits }));
      if (stored) limits = 'off';
      return lost('TypeError')();
    }));
    await useOrgStore.getState().load();
    await calm();
    await press('org-unreadable-off');
    await press('org-enforce-confirm');
    assert.match(words('org-switch-problem'), stored ? /没有当场确认；刚刚重新读过，职位限制现在是关着的/ : /^没有关掉：.*仍然开着/);
  }
});

/** A clock that stands still until it is moved. */
function stopClock() {
  const [held, timers] = [{ ...orgClock }, new Map<number, { ms: number; run: () => void }>()];
  let [time, ids] = [0, 0];
  Object.assign(orgClock, {
    after: (ms: number, run: () => void) => { timers.set(++ids, { ms: time + ms, run }); return ids; },
    cancel: (id: number) => { timers.delete(id); },
  });
  return {
    timers,
    pass: async (ms: number) => {
      time += ms;
      for (const [id, timer] of [...timers]) if (timer.ms <= time && timers.delete(id)) timer.run();
      await calm();
    },
    restore: () => Object.assign(orgClock, held),
  };
}
const never: Answer = () => new Promise(() => {});
/** The answer begins and never ends. */
const half: Answer = () => Promise.resolve({ ok: true, status: 200, json: never } as unknown as Response);

test('a service that never answers: the wait ends with the limit there already is, and then it is read', async () => {
  assert.equal(ORG_LIMIT_MS, VERSION_LIMIT_MS);
  for (const silent of [never, half]) {
    for (const [stored, back, says] of [
      [true, null, /^已保存。刚才没有收到答复/], [false, null, /^没有保存：.*原因：本地服务太久没有响应。/], [true, never, /^不知道有没有存上：.*原因：本地服务太久没有响应。/],
    ] as const) {
      const clock = stopClock();
      try {
        await open();
        await edit();
        [arrives, answer, read] = [stored, silent, back];
        await press('org-save');
        await clock.pass(ORG_LIMIT_MS - 1);
        assert.equal(words('org-save'), '正在保存…');
        await press('org-save');
        assert.equal(sent.length, 1, 'pressed again while it waits: nothing');
        await clock.pass(1);
        if (back) {
          assert.equal(words('org-save'), '正在重新读取…');
          await clock.pass(ORG_LIMIT_MS);
        }
        assert.match(words('org-save-bar'), says);
        assert.doesNotMatch(words('org-save-bar'), /正在/);
        assert.equal(sent.length, 1);
        assert.equal(clock.timers.size, 0, 'and no clock runs on');
      } finally {
        clock.restore();
      }
    }
  }
});

test('the page is left while the service is silent, the limit passes, the page is opened again: it says what became of it', async () => {
  const clock = stopClock();
  try {
    await open();
    await edit();
    [arrives, answer] = [false, never];
    await press('org-save');
    app.render(null);
    await calm();
    await clock.pass(ORG_LIMIT_MS - 1);
    app.render(React.createElement(OrgSettingsTab));
    await calm();
    assert.equal(words('org-save'), '正在保存…', 'opened again before that: still on its way');
    await press('org-save');
    app.render(null);
    await calm();
    await clock.pass(1);
    app.render(React.createElement(OrgSettingsTab));
    await calm();
    assert.match(words('org-doubt'), /^没有保存：/);
    assert.equal(sent.length, 1);
  } finally {
    clock.restore();
  }
});

test('an import and the limits: silence ends there as well', async () => {
  const clock = stopClock();
  try {
    await open();
    await choose();
    [arrives, answer] = [false, never];
    await press('org-import-confirm');
    assert.equal(words('org-import-confirm'), '正在导入…');
    await clock.pass(ORG_LIMIT_MS);
    assert.match(words('org-import-problem'), /^没有导入：.*原因：本地服务太久没有响应。/);
    await open({ on: true });
    [arrives, answer] = [false, never];
    await press('org-enforce-toggle');
    await press('org-enforce-confirm');
    await clock.pass(ORG_LIMIT_MS);
    assert.match(words('org-enforce-problem'), /^没有关掉：.*仍然开着。原因：本地服务太久没有响应。/);
    assert.equal(at('org-enforce-confirm').hasAttribute('disabled'), false);
  } finally {
    clock.restore();
  }
});

test('what is over before it was sent is not sent any more', async () => {
  const clock = stopClock();
  try {
    let signal: AbortSignal | null | undefined;
    const asked = createHttpOrgAdapter((_path: string, init?: RequestInit) => { signal = init?.signal; return never(); }, true).switchOff();
    await clock.pass(ORG_LIMIT_MS - 1);
    assert.equal(signal?.aborted, false);
    await clock.pass(1);
    assert.equal(signal?.aborted, true);
    const result = await asked;
    assert.equal(!result.ok && result.error.kind === 'failed' && result.error.error.kind, 'timeout');
  } finally {
    clock.restore();
  }
});

test('the same organization is known again as the kernel stores it, and another one is not', () => {
  const org: OrgSnapshot = createFakeOrg({ mode: 'demo' }).snapshot();
  const first = org.positions[0];
  const request = requestOf(patchPosition(draftOf(org), first.id, { name: 'e\u0301 ' }), false);
  const stored = { ...org, revision: 9, positions: org.positions.map((p) => (p.id === first.id ? { ...p, name: '\u00e9', sortOrder: p.sortOrder } : p)) };
  assert.equal(contentsOf(stored), contentsOf(request));
  assert.notEqual(contentsOf(org), contentsOf(request));
  for (const other of [
    { ...stored, rules: { ...org.rules, subtreeDispatch: !org.rules.subtreeDispatch } },
    { ...stored, members: org.members.slice(1) },
    { ...stored, positions: stored.positions.map((p) => ({ ...p, payMultiplierPct: p.payMultiplierPct + 1 })) },
  ]) assert.notEqual(contentsOf(other), contentsOf(request));
});

test('a file is imported when only the rows that were not ticked are left, with whoever stays for that', () => {
  const base: OrgCheckResponse = { revision: 2, diagnostics: [], changes: [], pay: [] };
  const member = { subject: 'member', change: 'removed', id: 'ghost', before: 150, after: 100, from: { id: 'pos_a', name: '乙' }, to: null } as const;
  const gone = (subject: 'position' | 'member', id: string, before: string | null): OrgImportChange => ({ subject, change: 'removed', id, fields: [{ field: 'reportsTo', before, after: null, wider: false }] });
  assert.equal(isImported(base, []), true);
  assert.equal(isImported({ ...base, pay: [member] }, []), true);
  assert.equal(isImported({ ...base, pay: [member] }, [{ subject: 'member', id: 'ghost' }]), false, 'ticked, and still to change');
  assert.equal(isImported({ ...base, pay: [member], changes: [gone('position', 'pos_a', null), gone('member', 'ghost', null)] }, []), true);
  assert.equal(isImported({ ...base, pay: [member], changes: [gone('member', 'ghost', 'claude')] }, []), false);
  assert.equal(isImported({ ...base, changes: [gone('position', 'pos_a', null)] }, []), false);
});

test('what of a write is stored is told piece by piece, whatever else changed beside it', () => {
  const org: OrgSnapshot = createFakeOrg({ mode: 'demo' }).snapshot();
  const [first, second] = org.positions;
  const mine = requestOf(patchPosition(draftOf(org), first.id, { name: '甲' }), false);
  const named = (names: Record<string, string>) => ({ ...org, positions: org.positions.map((p) => ({ ...p, name: names[p.id] ?? p.name })) });
  assert.equal(storedPart(org, mine, named({ [first.id]: '甲', [second.id]: '乙' })), 'all');
  assert.equal(storedPart(org, mine, named({ [second.id]: '乙' })), 'none');
  assert.equal(storedPart(org, mine, { ...named({ [first.id]: '甲' }), positions: named({ [first.id]: '甲' }).positions.filter((p) => p.id !== second.id) }), 'all', 'a row gone elsewhere is no order of mine');
  // One permission of a position, and somebody else another one of it.
  const grant = requestOf(patchPosition(draftOf(org), first.id, { grants: { ...first.grants, canWrite: !first.grants.canWrite } }), false);
  const other = { ...org, positions: org.positions.map((p) => (p.id === first.id ? { ...p, grants: { ...p.grants, canWrite: !p.grants.canWrite, advisable: !p.grants.advisable } } : p)) };
  assert.equal(storedPart(org, grant, other), 'all');
  // What was taken away counts: put back elsewhere, it is not as it was meant.
  const gone = { ...mine, positions: mine.positions.filter((p) => p.id !== second.id) };
  assert.equal(storedPart(org, gone, named({ [first.id]: '甲' })), 'some');
  assert.equal(storedPart(org, { ...gone, positions: org.positions.filter((p) => p.id !== second.id) }, { ...org, rules: { ...org.rules, subtreeDispatch: !org.rules.subtreeDispatch } }), 'none');
  // Nothing but the order.
  const turned = { ...mine, positions: org.positions.map((p, i) => ({ ...p, sortOrder: -i })) };
  assert.equal(storedPart(org, turned, org), 'none');
  // Rows added on both sides, and an order of mine that somebody else undid while the name stayed.
  const dept = (id: string, sortOrder: number) => ({ id, name: id, sortOrder });
  const added = { ...mine, departments: [...mine.departments, dept('dept_mine', 50)] };
  assert.equal(storedPart(org, added, { ...named({ [first.id]: '甲' }), departments: [dept('dept_other', -1), ...org.departments, dept('dept_mine', 50)] } as OrgSnapshot), 'all');
  assert.equal(storedPart(org, requestOf(draftOf(org), false), named({ [second.id]: '乙' })), null, 'nothing of mine to tell of');
  const both = { ...turned, positions: turned.positions.map((p) => (p.id === first.id ? { ...p, name: '甲' } : p)) };
  assert.equal(storedPart(org, both, named({ [first.id]: '甲' })), 'some');
  const pay = { subject: 'position', change: 'changed', id: 'pos_a', name: '甲', before: 100, after: 200 } as unknown as OrgCheckResponse['pay'][number];
  const base: OrgCheckResponse = { revision: 2, diagnostics: [], changes: [], pay: [pay] };
  assert.equal(importedPart(base, { ...base, pay: [] }, [{ subject: 'position', id: 'pos_a' }]), 'all');
  assert.equal(importedPart(base, base, [{ subject: 'position', id: 'pos_a' }]), 'none');
});
