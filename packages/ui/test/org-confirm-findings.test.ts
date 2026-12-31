// Block ORG-UI: a save that brings a new serious finding while the limits hold is refused by the kernel (409 ORG_NOT_READY)
// and is sent again only with the findings the user ticked one by one. The real settings page mounted by React on the small
// page of fixtures/miniPage.ts, with the page's real keys (components/heldKeys.ts), on the stand-in service, which is held
// here to what crates/kernel/src/org/routes_tests.rs says of the kernel. In a browser: scripts/verify-org-browser.py.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { after, afterEach, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import React from 'react';
import type { OrgDiagnostic, OrgDiagnosticCode, OrgSnapshot, PutOrgRequest } from '@agent-office/shared';
import { PageElement, PageEvent, User, openMiniPage, settle } from './fixtures/miniPage.ts';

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
  if (el.getAttribute('data-testid') === 'org-enforce-confirm') return box(300, 300, 100, 30);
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
    const btn = document.querySelector('[data-testid="org-enforce-confirm"]');
    if (btn && x >= 300 && x <= 400 && y >= 300 && y <= 330) return btn.hasAttribute('disabled') ? (btn.closest('[data-focus-place]') ?? document.body) : btn;
    return document.querySelector('[data-focus-place]') ?? document.body;
  },
});
const frame = (ms = 16) => { clock += ms; for (const run of frames.splice(0)) run(); };
const step = async () => { frame(16); await settle(); frame(16); };

const { createRoot } = await import('react-dom/client');
const { SEEN } = await vite.ssrLoadModule('/src/components/pressOrigin.ts');
await vite.ssrLoadModule('/src/components/heldKeys.ts');
const { useOfficeStore } = await vite.ssrLoadModule('/src/store/useOfficeStore.ts');
const { useOrgStore } = await vite.ssrLoadModule('/src/org/store.ts');
const { createHttpOrgAdapter, setOrgAdapter } = await vite.ssrLoadModule('/src/org/api.ts');
const { createFakeOrg } = await vite.ssrLoadModule('/src/org/fakeServer.ts');
const { OrgSettingsTab } = await vite.ssrLoadModule('/src/components/org/OrgSettingsTab.tsx');
const { ENFORCE_WORDS, REMOVED_WHILE_HELD, withoutPosition } = await vite.ssrLoadModule('/src/components/org/enforceText.ts');

const container = document.createElement('div');
document.body.appendChild(container);
const app = createRoot(container as unknown as Element);
const user = new User(step);
const TEAM = ['claude', 'codex', 'gemini'];
useOfficeStore.setState({ agents: [...TEAM, 'aider', 'cursor'].map((id) => ({ id, name: id, displayName: id, installed: true, status: 'IDLE' })) });

const find = (id: string): PageElement | undefined => document.querySelector(`[data-testid="${id}"]`) ?? undefined;
const at = (id: string): PageElement => { const el = find(id); assert.equal(!!el, true, id); return el!; };
/** Compared as a yes or no: a failed comparison of the element itself would print the whole page. */
const shown = (id: string) => !!find(id);
const focused = () => document.activeElement.getAttribute('data-testid');
const off = (id: string) => at(id).hasAttribute('disabled');
const both: OrgDiagnosticCode[] = ['NO_SUPERVISOR_ELIGIBLE', 'NO_REVIEWER_PATH'];

/** Lets the confirm button be seen for SEEN, moves the pointer to it, and clicks it as a user would. */
async function pressConfirm(waitMs = SEEN + 20) {
  const btn = at('org-enforce-confirm');
  frame(16);
  frame(16);
  frame(waitMs);
  document.body.dispatchEvent(new PageEvent('pointermove', { pointerType: 'mouse', clientX: 10, clientY: 10, screenX: 10, screenY: 10, buttons: 0 }));
  btn.dispatchEvent(new PageEvent('pointermove', { pointerType: 'mouse', clientX: 350, clientY: 315, screenX: 350, screenY: 315, buttons: 0 }));
  btn.dispatchEvent(new PageEvent('pointerdown', { button: 0, pointerType: 'mouse', clientX: 350, clientY: 315, screenX: 350, screenY: 315, buttons: 1 }));
  btn.dispatchEvent(new PageEvent('pointerup', { button: 0, pointerType: 'mouse', clientX: 350, clientY: 315, screenX: 350, screenY: 315, buttons: 0 }));
  if (!btn.hasAttribute('disabled')) btn.dispatchEvent(new PageEvent('click', { detail: 1, button: 0, clientX: 350, clientY: 315 }));
  await step();
}

let puts: PutOrgRequest[] = [];
/** Runs before the service hears a PUT; what it returns is the answer instead. */
let before: ((nth: number) => Response | Promise<void> | void) | null = null;
const requestOf = (org: OrgSnapshot, patch: Partial<PutOrgRequest> = {}): PutOrgRequest =>
  ({ revision: org.revision, enforced: org.enforced, rules: org.rules, positions: org.positions, departments: org.departments, members: org.members, ...patch });

/** The page on a stand-in service whose limits are on (`on`), nothing sent yet. */
async function open({ on = true, supervisors = [] as string[], agents = TEAM, enforceable = true } = {}) {
  const fake = createFakeOrg({ mode: 'demo', supervisors, agents });
  if (on) {
    const res = await fake.fetch('/api/org', { method: 'PUT', body: JSON.stringify(requestOf(fake.snapshot(), { enforced: true })) });
    assert.equal(res.status, 200);
  }
  puts = [];
  before = null;
  useOrgStore.getState().reset();
  setOrgAdapter(createHttpOrgAdapter(async (path: string, init?: RequestInit) => {
    if (init?.method === 'PUT') {
      puts.push(JSON.parse(String(init.body)));
      const instead = await before?.(puts.length);
      if (instead) return instead;
    }
    return fake.fetch(path, init);
  }, enforceable));
  app.render(React.createElement(OrgSettingsTab));
  await settle();
  return fake;
}
after(async () => { app.unmount(); await settle(); await vite.close(); });
afterEach(async () => {
  await user.up('Enter');
  if (find('org-enforce-cancel')) await user.mouse(at('org-enforce-cancel'));
  if (find('org-discard')) await user.mouse(at('org-discard'));
  app.render(null);
  await settle();
});

async function assign(agentId: string, positionId: string) {
  const list = at(`org-member-${agentId}`);
  list.value = positionId;
  // React asks the chosen option of the list.
  list.dispatchEvent(new PageEvent('change'));
  await settle();
}
async function tick(code: OrgDiagnosticCode) {
  const box = at(`org-ack-${code}`) as PageElement & { checked?: boolean };
  box.checked = !box.checked;
  box.dispatchEvent(new PageEvent('click'));
  await settle();
}
/** Claude, the only one who may lead and review, becomes a member of the staff. */
const nobodyLeads = () => assign('claude', 'pos.staff');

test('a refused save asks for every serious finding, and goes out again with exactly what was ticked', async () => {
  const fake = await open();
  await nobodyLeads();
  await user.mouse(at('org-save'));
  assert.deepEqual([puts.length, puts[0].enforced, 'acknowledge' in puts[0]], [1, true, false], 'the first try accepts nothing');
  assert.match(at('org-enforce-dialog').textContent, /保存后会有活卡住.*现在还没有保存.*没有任何成员可以当主控.*没有成员能复核/);
  assert.match(at('org-save-bar').textContent, /没有保存/);
  assert.equal(off('org-enforce-confirm'), true, 'nothing ticked');
  await user.mouse(at('org-enforce-confirm'));
  await tick('NO_REVIEWER_PATH');
  assert.equal(off('org-enforce-confirm'), true, 'one of two');
  await user.mouse(at('org-enforce-confirm'));
  assert.equal(puts.length, 1, 'nothing can be sent before all are ticked');
  await tick('NO_SUPERVISOR_ELIGIBLE');
  assert.equal(off('org-enforce-confirm'), false);
  await pressConfirm();
  const ack = (list: { code: OrgDiagnosticCode; digest?: string }[] | undefined) => (list ?? []).map((item) => item.code);
  assert.equal(puts.length, 2);
  assert.deepEqual(ack(puts[1].acknowledge), both);
  assert.equal(puts[1].acknowledge?.every((item) => typeof item.digest === 'string' && item.digest.length > 0), true);
  assert.deepEqual({ ...puts[1], acknowledge: undefined }, { ...puts[0], acknowledge: undefined }, 'the same change that was refused');
  assert.equal(fake.snapshot().members.find((m: { agentId: string }) => m.agentId === 'claude').positionId, 'pos.staff');
  assert.equal(fake.snapshot().enforced, true, 'a save does not switch the limits');
  assert.equal(shown('org-enforce-dialog'), false);
  assert.match(at('org-save-bar').textContent, /已保存/);
  // Accepted once: the next change is not asked about them again.
  await assign('codex', 'pos.staff');
  await user.mouse(at('org-save'));
  assert.deepEqual([puts.length, shown('org-enforce-dialog')], [3, false]);
  assert.match(at('org-save-bar').textContent, /已保存/);
});

test('no key says yes: the focus starts on the way back, a held Enter does nothing, and Enter on a tick sends nothing', async () => {
  await open();
  await nobodyLeads();
  at('org-save').focus();
  await user.down('Enter');
  await user.keep('Enter', true);
  assert.equal(focused(), 'org-enforce-cancel');
  assert.deepEqual([puts.length, shown('org-enforce-dialog')], [1, true], 'held: it neither confirms nor closes');
  await user.up('Enter');
  for (const code of both) {
    await tick(code);
    at(`org-ack-${code}`).focus();
    await user.tap('Enter');
  }
  assert.equal(puts.length, 1, 'with everything ticked, too');
  at('org-enforce-cancel').focus();
  await user.tap('Enter');
  assert.deepEqual([puts.length, shown('org-enforce-dialog')], [1, false], 'Enter where the focus starts goes back');
});

test('gone back: nothing is stored, the edit stays, and asked again no tick is left', async () => {
  const fake = await open();
  const revision = fake.snapshot().revision;
  await nobodyLeads();
  await user.mouse(at('org-save'));
  for (const code of both) await tick(code);
  await user.mouse(at('org-enforce-cancel'));
  assert.equal(fake.snapshot().revision, revision);
  assert.match(at('org-save-bar').textContent, /没有保存.*改动还在/);
  await user.mouse(at('org-save'));
  assert.equal('acknowledge' in puts[1], false);
  assert.equal(off('org-enforce-confirm'), true, 'unticked again');
});

test('other findings by the time of the yes: refused again, and only what was not read yet is unticked', async () => {
  const supervisors = ['claude'];
  await open({ supervisors });
  await nobodyLeads();
  await user.mouse(at('org-save'));
  assert.match(at('org-enforce-dialog').textContent, /有 1 个对话的主控，职位不允许当主控。涉及：[^，。]*claude/i);
  const all: OrgDiagnosticCode[] = ['NO_SUPERVISOR_ELIGIBLE', 'CURRENT_SUPERVISOR_NOT_ELIGIBLE', 'NO_REVIEWER_PATH'];
  for (const code of all) await tick(code);
  // The same code, now about somebody else as well. What keeps the same code and digest stays ticked;
  // a changed digest or a new finding is unticked.
  before = (nth) => {
    if (nth !== 2) return undefined;
    const sameReviewer = puts[1].acknowledge?.find((a) => a.code === 'NO_REVIEWER_PATH')?.digest ?? '';
    const later = [
      { code: 'CURRENT_SUPERVISOR_NOT_ELIGIBLE', severity: 'error', message: '有 2 个对话的主控，职位不允许当主控。', agentIds: ['claude', 'codex'], digest: 'changed-supervisors' },
      { code: 'NO_REVIEWER_PATH', severity: 'error', message: '没有成员能复核：所有任务都会停在“受阻，未合入”。', digest: sameReviewer },
      { code: 'REVIEWER_RANK_UNSATISFIABLE', severity: 'error', message: '没有一位能复核的成员职级高过所有干活的人，复核会一直受阻。', digest: 'new-rank-finding' },
    ];
    return new Response(JSON.stringify({ error: 'x', code: 'ORG_NOT_READY', diagnostics: later }), { status: 409 });
  };
  await pressConfirm();
  assert.deepEqual(puts[1].acknowledge?.map((a) => a.code), all);
  assert.match(at('org-enforce-problem').textContent, /没有保存：体检的结果又变了/);
  assert.equal(off('org-enforce-confirm'), true);
  await user.mouse(at('org-enforce-confirm'));
  await tick('REVIEWER_RANK_UNSATISFIABLE');
  assert.equal(off('org-enforce-confirm'), true, 'the finding about other members is not what was ticked');
  await tick('CURRENT_SUPERVISOR_NOT_ELIGIBLE');
  assert.equal(off('org-enforce-confirm'), false, 'what reads the same stays ticked');
  await pressConfirm();
  assert.deepEqual(puts[2].acknowledge?.map((a) => a.code), ['CURRENT_SUPERVISOR_NOT_ELIGIBLE', 'NO_REVIEWER_PATH', 'REVIEWER_RANK_UNSATISFIABLE']);
});

test('a tick is for the finding as it was read: the same words about another member, or other words about the same, have none', async () => {
  const all: OrgDiagnosticCode[] = ['NO_SUPERVISOR_ELIGIBLE', 'CURRENT_SUPERVISOR_NOT_ELIGIBLE', 'NO_REVIEWER_PATH'];
  const others: [string, (d: OrgDiagnostic) => OrgDiagnostic][] = [
    ['another member', (d) => ({ ...d, agentIds: ['codex'] })],
    ['other words', (d) => ({ ...d, message: '有 3 个对话的主控，职位不允许当主控。' })],
  ];
  for (const [what, change] of others) {
    const fake = await open({ supervisors: ['claude'] });
    await nobodyLeads();
    await user.mouse(at('org-save'));
    // What the page was shown, as the service says it; then the same again with one thing about one
    // finding changed, and a finding more: with every code accepted already, the page would take it for a kernel that applies none.
    const res: Response = await fake.fetch('/api/org', { method: 'PUT', body: JSON.stringify(puts[0]) });
    const read: OrgDiagnostic[] = (await res.json()).diagnostics;
    const now = [...read.map((d) => (d.code === 'CURRENT_SUPERVISOR_NOT_ELIGIBLE' ? change(d) : d)), { code: 'REVIEWER_RANK_UNSATISFIABLE', severity: 'error', message: 'x', digest: 'd-rank' }];
    assert.deepEqual([read.map((d) => d.code), read.find((d) => d.code === 'CURRENT_SUPERVISOR_NOT_ELIGIBLE')!.agentIds], [all, ['claude']]);
    for (const code of all) await tick(code);
    before = (nth) => (nth === 2 ? new Response(JSON.stringify({ error: 'x', code: 'ORG_NOT_READY', diagnostics: now }), { status: 409 }) : undefined);
    await pressConfirm();
    assert.equal(puts.length, 2);
    await tick('REVIEWER_RANK_UNSATISFIABLE');
    assert.equal(off('org-enforce-confirm'), true, `${what}: not what was ticked`);
    await tick('CURRENT_SUPERVISOR_NOT_ELIGIBLE');
    assert.equal(off('org-enforce-confirm'), false, `${what}: only that one was open`);
    await user.mouse(at('org-enforce-cancel'));
    await user.mouse(at('org-discard'));
    app.render(null);
    await settle();
  }
});

test('the question is about the change that was refused: another edit closes it, and the save after that asks anew', async () => {
  // While it is open, everything ticked.
  const fake = await open();
  const revision = fake.snapshot().revision;
  await nobodyLeads();
  await user.mouse(at('org-save'));
  for (const code of both) await tick(code);
  await assign('gemini', 'pos.manager');
  assert.equal(shown('org-enforce-dialog'), false, 'edited: the old question is gone');
  await user.mouse(at('org-save'));
  assert.deepEqual([puts.length, 'acknowledge' in puts[1], shown('org-enforce-dialog')], [2, false, true]);
  assert.equal(off('org-enforce-confirm'), true, 'the old ticks are not for this one');
  assert.equal(fake.snapshot().revision, revision, 'nothing stored');
  await user.mouse(at('org-enforce-cancel'));
  await user.mouse(at('org-discard'));
  app.render(null);
  await settle();
  // While the save it answers is still on its way.
  await open();
  await nobodyLeads();
  let go = () => {};
  const wait = new Promise<void>((done) => { go = done; });
  before = (nth) => (nth === 1 ? wait : undefined);
  await user.mouse(at('org-save'));
  await assign('gemini', 'pos.manager');
  go();
  await settle();
  assert.equal(shown('org-enforce-dialog'), false, 'the answer was about the change before');
  await user.mouse(at('org-save'));
  assert.deepEqual([puts.length, 'acknowledge' in puts[1], shown('org-enforce-dialog')], [2, false, true]);
});

test('while a save is on its way, pressing again sends nothing', async () => {
  await open();
  await nobodyLeads();
  let go = () => {};
  const held = () => new Promise<void>((done) => { go = done; });
  before = held;
  await user.mouse(at('org-save'));
  await user.mouse(at('org-save'));
  assert.equal(puts.length, 1, 'the save button');
  go();
  await settle();
  for (const code of both) await tick(code);
  await pressConfirm();
  assert.equal(off('org-enforce-confirm'), true, 'the yes is off while it is being sent');
  await pressConfirm();
  assert.equal(puts.length, 2, 'the yes');
  go();
  await settle();
  assert.match(at('org-save-bar').textContent, /已保存/);
  assert.equal(puts.length, 2);
});

test('a finding that is only a warning is shown with who it is about, and asks for no tick', async () => {
  await open();
  await nobodyLeads();
  const diagnostics = [{ code: 'NO_REVIEWER_PATH', severity: 'error', message: '没有成员能复核。', digest: 'd-rev' },
    { code: 'SUBTREE_EMPTY', severity: 'warn', message: '当主控的人没有下属。', agentIds: ['codex'] }];
  before = (nth) => (nth === 1 ? new Response(JSON.stringify({ error: 'x', code: 'ORG_NOT_READY', diagnostics }), { status: 409 }) : undefined);
  await user.mouse(at('org-save'));
  assert.match(at('org-enforce-dialog').textContent, /当主控的人没有下属。涉及：[^，。]*codex/i);
  assert.equal(shown('org-ack-SUBTREE_EMPTY'), false);
  await tick('NO_REVIEWER_PATH');
  await pressConfirm();
  assert.deepEqual(puts[1].acknowledge, [{ code: 'NO_REVIEWER_PATH', digest: 'd-rev' }]);
});

test('closed while the yes was on its way, the question does not come back by itself', async () => {
  await open();
  await nobodyLeads();
  await user.mouse(at('org-save'));
  for (const code of both) await tick(code);
  let go = () => {};
  const wait = new Promise<void>((done) => { go = done; });
  before = (nth) => (nth === 2 ? wait.then(() => new Response(JSON.stringify({
    error: 'x', code: 'ORG_NOT_READY', diagnostics: [{ code: 'REVIEWER_RANK_UNSATISFIABLE', severity: 'error', message: 'y', digest: 'd-rank' }],
  }), { status: 409 })) as unknown as Response : undefined);
  await pressConfirm();
  await user.mouse(at('org-enforce-cancel'));
  go();
  await settle();
  assert.equal(shown('org-enforce-dialog'), false);
  assert.match(at('org-save-bar').textContent, /没有保存/);
});

test('changed elsewhere, or failed: the question closes and the page says why', async () => {
  for (const [status, body, words] of [
    [409, { error: 'x', code: 'REVISION_CONFLICT' }, /没有保存：组织架构刚在别处被改过/], [500, { error: 'boom' }, /没有保存|没能保存|保存/],
  ] as const) {
    await open();
    await nobodyLeads();
    await user.mouse(at('org-save'));
    for (const code of both) await tick(code);
    before = (nth) => (nth === 2 ? new Response(JSON.stringify(body), { status }) : undefined);
    await pressConfirm();
    assert.equal(shown('org-enforce-dialog'), false);
    assert.match(at('org-save-error').textContent, words);
    await user.mouse(at('org-discard'));
    app.render(null);
    await settle();
  }
});

test('a kernel that applies no positions: no tick helps, nothing is asked in vain, and the page never says they hold', async () => {
  const notYet = () => new Response(JSON.stringify({
    error: '这一版还不能让职位限制生效，没有保存', code: 'ORG_NOT_READY', diagnostics: [{ code: 'NO_REVIEWER_PATH', severity: 'error', message: 'x', digest: 'd-rev' }],
  }), { status: 409 });
  // This version: the page knows, the switch is off and says why.
  await open({ on: false, enforceable: false });
  assert.match(at('org-enforcement').textContent, /职位限制：未生效.*这一版还不能让职位限制生效/);
  assert.equal(off('org-enforce-toggle'), true);
  assert.doesNotMatch(at('org-page').textContent, /已生效/);
  app.render(null);
  await settle();
  // A page that believes they hold, on a kernel that is not able to.
  for (const enforceable of [false, true]) {
    const fake = await open({ enforceable });
    await nobodyLeads();
    before = notYet;
    await user.mouse(at('org-save'));
    assert.equal(shown('org-enforce-dialog'), enforceable, 'known to be in vain: not asked');
    if (enforceable) {
      await tick('NO_REVIEWER_PATH');
      const org = fake.snapshot();
      Object.assign(fake, { fetch: () => Promise.resolve(new Response(JSON.stringify({ ...org, enforced: false }), { status: 200 })) });
      await pressConfirm();
      assert.equal(shown('org-enforce-dialog'), false);
      assert.match(at('org-enforcement').textContent, /职位限制：未生效/, 'read again');
    }
    assert.match(at('org-save-bar').textContent, /没有保存：这一版的本地服务还不能让职位限制生效/);
    await user.mouse(at('org-discard'));
    app.render(null);
    await settle();
  }
});

/** The page with the limits on and Codex in a position that is gone; `switchOff` answers its own way off. */
async function openLost(switchOff: () => Response) {
  const fake = await open();
  const sent: string[] = [];
  let enforced = true;
  const lost = [{ code: 'POSITION_LOST', severity: 'error', message: '有成员的职位找不到了。', agentIds: ['codex'], digest: 'd-lost' },
    { code: 'CURRENT_SUPERVISOR_NOT_ELIGIBLE', severity: 'error', message: '有 1 个对话的主控，职位不允许当主控。', agentIds: ['codex'], digest: 'd-sup' }];
  setOrgAdapter(createHttpOrgAdapter(async (path: string, init?: RequestInit) => {
    if (init?.method && init.method !== 'GET') sent.push(`${init.method} ${path}`);
    if (path === '/api/org/switch-off') {
      const answer = switchOff();
      if (answer.ok) enforced = false;
      return answer;
    }
    if (path !== '/api/org' || init?.method === 'PUT') return fake.fetch(path, init);
    const org = fake.snapshot();
    const members = org.members.map((m: { agentId: string }) => (m.agentId === 'codex' ? { ...m, positionId: 'pos.gone' } : m));
    return new Response(JSON.stringify({ ...org, revision: org.revision + (enforced ? 0 : 1), enforced, members, diagnostics: lost }), { status: 200 });
  }, true));
  useOrgStore.getState().reset();
  await useOrgStore.getState().load();
  await settle();
  return sent;
}

test('a position is gone: switching off asks as ever and goes its own way, with nothing to tick and no save; switching on says once who it is about', async () => {
  const sent = await openLost(() => new Response(null, { status: 204 }));
  at('org-enforce-toggle').focus();
  await user.down('Enter');
  await user.keep('Enter', true);
  assert.deepEqual([shown('org-enforce-dialog'), focused(), sent], [true, 'org-enforce-cancel', []], 'no key says yes');
  await user.up('Enter');
  assert.match(at('org-enforce-dialog').textContent, /关掉职位限制.*正在做的任务也立刻不受限制/);
  assert.deepEqual([shown('org-ack-POSITION_LOST'), shown('org-ack-CURRENT_SUPERVISOR_NOT_ELIGIBLE'), off('org-enforce-confirm')], [false, false, false], 'loosening asks for no finding');
  await pressConfirm();
  assert.deepEqual(sent, ['POST /api/org/switch-off']);
  assert.equal(at('org-enforcement').getAttribute('data-enforced'), 'false');
  await user.mouse(at('org-enforce-toggle'));
  const said = at('org-enforce-dialog').textContent;
  assert.match(said, /有成员的职位找不到了。找不到职位的是：[^，。]*codex[^，。]*。我知道/i);
  assert.match(said, /职位不允许当主控。涉及：[^，。]*codex/i);
  assert.equal(said.match(/涉及：/g)?.length, 1, 'named once each');
  assert.doesNotMatch(at('org-enforce-unplaced').textContent, /codex/i, 'a position that is gone is not "no position"');
  assert.equal(off('org-enforce-confirm'), true);
});

test('a save while the data is not reached for a moment: no question about findings, and it is not taken for a kernel that applies none', async () => {
  await open();
  await nobodyLeads();
  const busy = () => new Response(JSON.stringify({ error: '没有读到', code: 'ORG_NOT_READ' }), { status: 409 });
  before = (nth) => (nth === 1 ? busy() : undefined);
  await user.mouse(at('org-save'));
  assert.equal(shown('org-enforce-dialog'), false);
  assert.match(at('org-save-error').textContent, /这一刻没有读到/);
  // Nor as the answer to a yes; and the change is still there to be saved.
  await user.mouse(at('org-save'));
  for (const code of both) await tick(code);
  before = busy;
  await pressConfirm();
  assert.equal(shown('org-enforce-dialog'), false);
  assert.match(at('org-save-error').textContent, /这一刻没有读到/);
  assert.doesNotMatch(at('org-save-bar').textContent, /还不能让职位限制生效|还没确认/);
  assert.equal(at('org-member-claude').value, 'pos.staff');
});

test('switching on names who has no position and what still holds for them; switching off says it reaches running work at once', async () => {
  await open({ on: false });
  await user.mouse(at('org-enforce-toggle'));
  const on = at('org-enforce-dialog').textContent;
  assert.match(on, /正在做的任务从下一步起也受限制/);
  assert.match(at('org-enforce-unplaced').textContent, /^没有职位的成员不受职位权限限制，现在是：[^、]*cursor。单独给他们设的上限和全公司规则照样有效。$/i);
  assert.equal(focused(), 'org-enforce-cancel');
  await pressConfirm();
  assert.match(at('org-enforcement').textContent, /职位限制：已生效/);
  assert.match(at('org-no-position-note').textContent, /没有职位的成员不受职位权限限制；单独给他们设的上限和下面的全公司规则照样有效/);
  await user.mouse(at('org-enforce-toggle'));
  assert.match(at('org-enforce-dialog').textContent, /正在做的任务也立刻不受限制/);
  assert.equal(focused(), 'org-enforce-cancel');
});

test('deleting a held position names only who holds it, and what they are free of only while the limits hold', async () => {
  for (const on of [true, false]) {
    await open({ on });
    await user.mouse(at('org-position-pos.staff'));
    await user.mouse(at('org-position-remove'));
    const said = at('org-position-remove-confirm').textContent;
    const [names] = said.split(' 正担任这个职位');
    assert.deepEqual(names.split('、').map((n) => n.toLowerCase().replace(/ .*/, '')).sort(), ['aider', 'gemini'], 'nobody else');
    assert.equal(said.includes('也就不受职位权限限制。单独给他们设的上限和全公司规则照样有效。限制生效后才开始、还没做完的任务，仍要守开始时的规定。'), on, said);
    if (!on) assert.match(said, /现在有没有职位，干活都一样/);
    assert.equal(said.includes('仍要守开始时的规定') || said.includes('照样有效'), on, 'nothing holds while they are off');
    app.render(null);
    await settle();
  }
});

test('wording: what the kernel does with a run under way (crates/kernel/src/org/effective.rs)', () => {
  const kernel = readFileSync(new URL('../../../crates/kernel/src/org/effective.rs', import.meta.url), 'utf8');
  // The three facts the sentences stand on; when one of these goes, the sentences have to be read again.
  assert.match(kernel, /tightening takes hold in the middle of a run, and loosening does not widen it/);
  assert.match(kernel, /off, a run that began under limits is free of them at once/);
  assert.match(kernel, /self\.now\.iter\(\)\.chain\(&self\.start\)/);
  assert.match(ENFORCE_WORDS.on.body, /正在做的任务从下一步起也受限制/);
  assert.match(ENFORCE_WORDS.off.body, /职位权限、单独给成员设的上限和全公司规则都不再拦，正在做的任务也立刻不受限制/);
  assert.match(ENFORCE_WORDS.save.body, /收紧的，正在做的任务从下一步起就要守；放宽的，限制生效后才开始、还没做完的任务仍要守开始时的规定/);
  assert.match(REMOVED_WHILE_HELD, /单独给他们设的上限和全公司规则照样有效/);
  assert.equal(withoutPosition([]), '没有职位的成员不受职位权限限制。单独给他们设的上限和全公司规则照样有效。');
});

test('the stand-in refuses what the kernel refuses (crates/kernel/src/org/routes_tests.rs)', async () => {
  const supervisors = ['claude', 'codex'];
  // Codex may not lead already when they are switched on.
  const fake = createFakeOrg({ mode: 'demo', supervisors });
  const ackOf = (list: readonly OrgDiagnostic[]) => list.filter((d) => d.severity === 'error').map((d) => ({ code: d.code, digest: d.digest! }));
  const save = async (patch: Partial<PutOrgRequest>) => {
    const res: Response = await fake.fetch('/api/org', { method: 'PUT', body: JSON.stringify(requestOf(fake.snapshot(), patch)) });
    const body = await res.json();
    return {
      status: res.status, code: body.code ?? null, path: body.path ?? null,
      diagnostics: (body.diagnostics ?? []) as OrgDiagnostic[],
      found: (body.diagnostics ?? []).map((d: { code: string }) => d.code) as string[],
    };
  };
  const place = (...rows: [string, string][]) => rows.map(([agentId, positionId]) => ({ agentId, positionId, departmentId: null, reportsTo: null, personalDuty: '', limits: {} }));
  const lead = place(['claude', 'pos.gm'], ['codex', 'pos.manager']);
  assert.deepEqual([await save({ enforced: true, members: lead }).then((r) => [r.status, r.path])], [[400, 'enforced']], 'on, and nothing else in the request');
  assert.deepEqual([await save({ acknowledge: [{ code: 'ALL' as OrgDiagnosticCode, digest: 'x' }] }).then((r) => [r.status, r.path])], [[400, 'acknowledge[0]']]);
  assert.equal((await save({ members: lead })).status, 200);
  const firstRefused = await save({ enforced: true });
  assert.equal(firstRefused.code, 'ORG_NOT_READY');
  assert.equal((await save({ enforced: true, acknowledge: ['CURRENT_SUPERVISOR_NOT_ELIGIBLE' as never] })).status, 409, 'code only without digest is refused');
  assert.equal((await save({ enforced: true, acknowledge: ackOf(firstRefused.diagnostics) })).status, 200);
  const { revision } = fake.snapshot();
  assert.equal((await save({})).status, 200);
  assert.equal(fake.snapshot().revision, revision, 'a write that changes nothing keeps the revision');
  // What was there is not asked again; the same code about one more member is new, and the answer lists everything.
  assert.equal((await save({ rules: { subtreeDispatch: false, reviewerOutranks: false } })).status, 200);
  const down = place(['claude', 'pos.manager'], ['codex', 'pos.manager'], ['gemini', 'pos.gm']);
  const refused = await save({ members: down });
  assert.deepEqual([refused.status, refused.code, refused.found], [409, 'ORG_NOT_READY', ['CURRENT_SUPERVISOR_NOT_ELIGIBLE']]);
  assert.equal((await save({ members: down, acknowledge: [{ code: 'NO_REVIEWER_PATH', digest: 'x' }] })).status, 409, 'another code is no answer');
  assert.equal((await save({ members: down, acknowledge: ackOf(firstRefused.diagnostics) })).status, 409, 'stale digest is no answer');
  assert.equal((await save({ members: down, acknowledge: ackOf(refused.diagnostics) })).status, 200);
  // Off needs nothing, whatever comes with it.
  assert.equal((await save({ enforced: false, members: place(...TEAM.map((id): [string, string] => [id, 'pos.staff'])) })).status, 200);
  const unable = createFakeOrg({ mode: 'demo', enforceable: false });
  const res: Response = await unable.fetch('/api/org', { method: 'PUT', body: JSON.stringify(requestOf(unable.snapshot(), { enforced: true, acknowledge: both.map((code) => ({ code, digest: 'x' })) })) });
  assert.deepEqual([res.status, (await res.json()).code, unable.snapshot().enforced], [409, 'ORG_NOT_READY', false]);
});

test('409 with same code and different digest clears the old tick and stays open', async () => {
  await open({ supervisors: ['claude'] });
  await nobodyLeads();
  await user.mouse(at('org-save'));
  const all: OrgDiagnosticCode[] = ['NO_SUPERVISOR_ELIGIBLE', 'CURRENT_SUPERVISOR_NOT_ELIGIBLE', 'NO_REVIEWER_PATH'];
  for (const code of all) await tick(code);
  const refreshed = [
    { code: 'NO_SUPERVISOR_ELIGIBLE', severity: 'error', message: '没有任何成员可以当主控，新需求会没人出方案。', digest: 'same-no-sup' },
    { code: 'CURRENT_SUPERVISOR_NOT_ELIGIBLE', severity: 'error', message: '有 1 个对话的主控，职位不允许当主控。', agentIds: ['claude'], sessionIds: ['s1', 's2'], digest: 'changed-session-digest' },
    { code: 'NO_REVIEWER_PATH', severity: 'error', message: '没有成员能复核：所有任务都会停在“受阻，未合入”。', digest: 'same-no-rev' },
  ];
  before = (nth) => (nth === 2 ? new Response(JSON.stringify({ error: 'x', code: 'ORG_NOT_READY', diagnostics: refreshed }), { status: 409 }) : undefined);
  await pressConfirm();
  assert.equal(shown('org-enforce-dialog'), true, 'same code with new digest must keep the dialog open');
  assert.equal(off('org-enforce-confirm'), true, 'old tick for changed digest must be cleared');
});

test('an error finding without a digest disables confirmation and explains why in the dialog', async () => {
  await open();
  await nobodyLeads();
  const missing = [{ code: 'NO_REVIEWER_PATH', severity: 'error', message: '没有成员能复核。' }];
  before = (nth) => (nth === 1 ? new Response(JSON.stringify({ error: 'x', code: 'ORG_NOT_READY', diagnostics: missing }), { status: 409 }) : undefined);
  await user.mouse(at('org-save'));
  assert.equal(shown('org-enforce-dialog'), true);
  assert.equal(off('org-ack-NO_REVIEWER_PATH'), true, 'checkbox without digest cannot be ticked');
  assert.equal(off('org-enforce-confirm'), true, 'confirm button stays disabled without digest');
  assert.match(at('org-enforce-no-digest').textContent, /本地服务没给出核对用的编号，现在没法确认/);
});

async function openConfirmGuardDialog() {
  await open();
  await nobodyLeads();
  await user.mouse(at('org-save'));
  assert.equal(focused(), 'org-enforce-cancel', 'confirm button is not default focus');
  const btn = at('org-enforce-confirm');
  const moveToBtn = () => {
    document.body.dispatchEvent(new PageEvent('pointermove', { pointerType: 'mouse', clientX: 10, clientY: 10, screenX: 10, screenY: 10, buttons: 0 }));
    btn.dispatchEvent(new PageEvent('pointermove', { pointerType: 'mouse', clientX: 350, clientY: 315, screenX: 350, screenY: 315, buttons: 0 }));
  };
  return { btn, moveToBtn };
}

test('confirm button rejects early-press-late-release via agreesTo + useSecondPress', async () => {
  const { btn, moveToBtn } = await openConfirmGuardDialog();
  frame(16); frame(16); frame(SEEN + 20);
  moveToBtn();
  const hitWhileDisabled = (document as unknown as { elementFromPoint(x: number, y: number): PageElement }).elementFromPoint(350, 315);
  hitWhileDisabled.dispatchEvent(new PageEvent('pointerdown', { button: 0, pointerType: 'mouse', clientX: 350, clientY: 315, screenX: 350, screenY: 315, buttons: 1 }));
  for (const code of both) await tick(code);
  assert.equal(off('org-enforce-confirm'), false);
  btn.dispatchEvent(new PageEvent('pointerup', { button: 0, pointerType: 'mouse', clientX: 350, clientY: 315, screenX: 350, screenY: 315, buttons: 0 }));
  btn.dispatchEvent(new PageEvent('click', { detail: 1, button: 0, clientX: 350, clientY: 315 }));
  await step();
  assert.equal(puts.length, 1, 'early press + late release does not confirm');
  assert.match(at('org-enforce-not-meant').textContent, /没有保存：/);
});

test('confirm button rejects rapid press within 500ms via agreesTo + useSecondPress', async () => {
  const { btn, moveToBtn } = await openConfirmGuardDialog();
  for (const code of both) await tick(code);
  frame(16); frame(16); frame(SEEN + 20);
  // A prior press 100ms ago sets lastPress, then rapid click 100ms later must not confirm.
  document.body.dispatchEvent(new PageEvent('pointerdown', { button: 0, pointerType: 'mouse', clientX: 10, clientY: 10, screenX: 10, screenY: 10, buttons: 1 }));
  document.body.dispatchEvent(new PageEvent('pointerup', { button: 0, pointerType: 'mouse', clientX: 10, clientY: 10, screenX: 10, screenY: 10, buttons: 0 }));
  frame(100);
  moveToBtn();
  btn.dispatchEvent(new PageEvent('pointerdown', { button: 0, pointerType: 'mouse', clientX: 350, clientY: 315, screenX: 350, screenY: 315, buttons: 1 }));
  btn.dispatchEvent(new PageEvent('pointerup', { button: 0, pointerType: 'mouse', clientX: 350, clientY: 315, screenX: 350, screenY: 315, buttons: 0 }));
  btn.dispatchEvent(new PageEvent('click', { detail: 1, button: 0, clientX: 350, clientY: 315 }));
  await step();
  assert.equal(puts.length, 1, 'rapid press within 500ms does not confirm');
  assert.match(at('org-enforce-not-meant').textContent, /没有保存：/);
  // Fresh single press after >= SEEN confirms.
  await pressConfirm();
  assert.equal(puts.length, 2, 'fresh press after SEEN confirms');
});

test('confirm button rejects double-click detail=2 and missing event timeStamp via agreesTo + useSecondPress', async () => {
  const { btn, moveToBtn } = await openConfirmGuardDialog();
  for (const code of both) await tick(code);
  frame(16); frame(16); frame(SEEN + 20);
  moveToBtn();
  // Double-click detail=2 within burst -> must not confirm.
  document.body.dispatchEvent(new PageEvent('pointerdown', { button: 0, pointerType: 'mouse', clientX: 10, clientY: 10, screenX: 10, screenY: 10, buttons: 1 }));
  document.body.dispatchEvent(new PageEvent('pointerup', { button: 0, pointerType: 'mouse', clientX: 10, clientY: 10, screenX: 10, screenY: 10, buttons: 0 }));
  frame(100);
  moveToBtn();
  btn.dispatchEvent(new PageEvent('pointerdown', { button: 0, pointerType: 'mouse', clientX: 350, clientY: 315, screenX: 350, screenY: 315, buttons: 1 }));
  btn.dispatchEvent(new PageEvent('pointerup', { button: 0, pointerType: 'mouse', clientX: 350, clientY: 315, screenX: 350, screenY: 315, buttons: 0 }));
  btn.dispatchEvent(new PageEvent('click', { detail: 2, button: 0, clientX: 350, clientY: 315 }));
  await step();
  assert.equal(puts.length, 1, 'double-click (detail=2) does not confirm');
  // Missing timeStamp (0) on pointerdown -> treated as not enough.
  frame(16); frame(16); frame(SEEN + 20);
  moveToBtn();
  btn.dispatchEvent(new PageEvent('pointerdown', { button: 0, pointerType: 'mouse', clientX: 350, clientY: 315, screenX: 350, screenY: 315, buttons: 1, timeStamp: 0 }));
  btn.dispatchEvent(new PageEvent('pointerup', { button: 0, pointerType: 'mouse', clientX: 350, clientY: 315, screenX: 350, screenY: 315, buttons: 0, timeStamp: 0 }));
  btn.dispatchEvent(new PageEvent('click', { detail: 1, button: 0, clientX: 350, clientY: 315, timeStamp: 0 }));
  await step();
  assert.equal(puts.length, 1, 'missing timeStamp is treated as not enough');
  // Fresh single press after >= SEEN -> confirms.
  await pressConfirm();
  assert.equal(puts.length, 2, 'fresh press after SEEN confirms');
});

test('a button that cannot be pressed has a dashed edge, on every kind of button', () => {
  const css = readFileSync(new URL('../src/index.css', import.meta.url), 'utf8').replace(/\/\*[\s\S]*?\*\//g, '');
  const rules = [...css.matchAll(/([^{}]+)\{([^{}]*)\}/g)].map(([, on, what]) => ({ on: on.split(',').map((s) => s.trim()), what }));
  const muted = '.ao-btn-disabled-muted';
  const fading = ['.ao-btn-quiet:disabled', '.ao-btn:disabled', ".ao-btn[aria-disabled='true']"];
  const steady = ['.ao-btn-primary:not(.ao-btn-send):disabled', '.ao-btn-send:disabled'];
  const dashed = rules.filter((r) => /border-style:\s*dashed/.test(r.what) && r.on.some((s) => s.startsWith('.ao-btn')));
  assert.deepEqual(dashed.map((r) => r.on.sort()), [fading, steady, [muted]]);
  // Dark enough to be seen on a faded button (how dark: ui-contrast.test.ts), and no later rule draws the edge of a disabled one fainter again.
  assert.match(dashed[0].what, /border-color:\s*var\(--ao-btn-off-edge\)/);
  assert.match(dashed[1].what, /border-color:\s*var\(--ao-text-secondary\)/);
  const later = rules.slice(rules.indexOf(dashed[1]) + 1).filter((r) => /border/.test(r.what) && r.on.some((s) => /ao-btn.*disabled/.test(s.replace(/:not\([^)]*\)\)?/g, ''))));
  assert.deepEqual(later.map((r) => [...r.on, /border-color:\s*var\(--ao-text-muted\)/.test(r.what), /border-style:(?!\s*dashed)/.test(r.what)]),
    [[muted, true, false], [`[data-theme='dark'] ${muted}`, true, false]]);
});
