// The salary multipliers of an import (block R2b): each row has a tick of its own, none is ticked for the user, and
// only what was ticked is sent. The sums first, then the real dialog mounted by React on the small page of
// fixtures/miniPage.ts. In a browser with the real kernel: scripts/verify-org-browser.py.
import assert from 'node:assert/strict';
import { join } from 'node:path';
import { after, afterEach, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import React from 'react';
import type { OrgCheckResponse, OrgImportChange, OrgImportRequest, OrgPayChange } from '@agent-office/shared';
import { PageElement, PageEvent, User, openMiniPage, settle } from './fixtures/miniPage.ts';
import { introOf, mayImport, toConfirm } from '../src/components/org/orgImport.ts';
import { NOTHING_ACCEPTED, PAY_TEXT, acceptedRows, heldText, payChangeText, payDoes, payKey, payMoveText, payOutcome, payStatusText, withPay } from '../src/components/org/orgPay.ts';
import type { OrgAdapter } from '../src/org/api.ts';
import { FIXTURE_ORG_DEMO } from '../src/org/fixture.ts';

const root = fileURLToPath(new URL('../', import.meta.url));
const { createServer } = await import(pathToFileURL(join(root, 'node_modules/vite/dist/node/index.js')).href);
const vite = await createServer({
  root, configFile: false, logLevel: 'error', esbuild: { jsx: 'automatic' },
  server: { middlewareMode: true, hmr: false, watch: null }, optimizeDeps: { noDiscovery: true, include: [] },
});
const { document } = openMiniPage();
// A dialog that keeps the focus inside watches for controls that go away; nothing here waits for that.
Object.assign(globalThis, { MutationObserver: class { observe() {} disconnect() {} } });
const { createRoot } = await import('react-dom/client');
const { OrgTransfer } = await vite.ssrLoadModule('/src/components/org/OrgTransfer.tsx');
const { setOrgAdapter } = await vite.ssrLoadModule('/src/org/api.ts');

const A = { id: 'pos.a', name: '甲' }, B = { id: 'pos.b', name: '乙' }, C = { id: 'pos.c', name: '丙' };
const position = (at: { id: string; name: string }, before: number, after: number, change: OrgPayChange['change'] = 'changed'): OrgPayChange =>
  ({ subject: 'position', change, ...at, before, after });
const member = (id: string, from: typeof A | null, to: typeof A | null, before: number, after: number, more: Partial<OrgPayChange> = {}): OrgPayChange =>
  ({ subject: 'member', change: 'changed', id, before, after, from, to, wider: false, ...more });
const ticked = (...rows: OrgPayChange[]) => rows.reduce((set, row) => withPay(set, row, true), NOTHING_ACCEPTED);

test('pay: a member keeps the multiplier by staying, and goes along where nothing changes', () => {
  const a = position(A, 100, 200), b = position(B, 200, 100), c = position(C, 100, 250, 'added');
  const up = member('up', A, C, 100, 250), there = member('there', A, B, 100, 100), plain = member('plain', C, { id: 'pos.d', name: '丁' }, 100, 150);
  const pay = [a, b, c, up, there, plain];
  const all = (row: OrgPayChange, ...yes: OrgPayChange[]) => payOutcome(row, pay, ticked(...yes));
  assert.deepEqual([all(a), all(a, a)].map((o) => o.pct), [100, 200]);
  // The new position is not accepted either: it pays the default, and the member may go there.
  assert.deepEqual(all(up), { pct: 100, moves: true });
  assert.deepEqual(all(up, c), { pct: 100, moves: false });
  assert.deepEqual(all(up, a, c), { pct: 200, moves: false }, 'who stays goes with the position');
  assert.deepEqual(all(up, c, up), { pct: 250, moves: true });
  assert.deepEqual(all(up, up), { pct: 100, moves: true });
  // The same number in the file, but not in the position as it is now.
  assert.deepEqual(all(there), { pct: 100, moves: false });
  assert.deepEqual(all(there, b), { pct: 100, moves: true });
  assert.deepEqual(all(there, there), { pct: 200, moves: true });
  assert.deepEqual(all(plain), { pct: 100, moves: false });
  assert.equal(payDoes([a, plain], NOTHING_ACCEPTED), false);
  assert.equal(payDoes([a, plain], ticked(a)), true);
  assert.equal(payDoes(pay, NOTHING_ACCEPTED), true, 'somebody moves without another salary');
  assert.deepEqual(acceptedRows(pay, ticked(there, a)), [{ subject: 'position', id: A.id }, { subject: 'member', id: 'there' }]);
  assert.deepEqual([...withPay(ticked(a, up), a, false)], [payKey(up)]);
});

test('pay: every row says from what to what, and in words what happens to it', () => {
  const a = position(A, 100, 200), fresh = position(C, 100, 250, 'added'), move = member('codex', A, B, 100, 150), first = member('new', null, B, 100, 150, { change: 'added' });
  assert.equal(payChangeText(a), '从 100% 变成 200%');
  assert.equal(payChangeText(fresh), '从 100% 变成 250%（新职位，默认 100%）');
  assert.match(payChangeText(first), /^从 100% 变成 150%/);
  assert.match(payChangeText(member('x', A, B, 100, 100)), /「乙」现在不是这个数/);
  assert.equal(payMoveText(a), null);
  assert.equal(payMoveText(move), '职位：「甲」 → 「乙」');
  assert.equal(payMoveText(member('x', A, null, 150, 100)), '职位：「甲」 → 没有职位');
  const pay = [a, fresh, move, first];
  const said = (row: OrgPayChange, ...yes: OrgPayChange[]) => payStatusText(row, pay, ticked(...yes));
  assert.equal(said(a), '没勾选：不改，保持 100%');
  assert.equal(said(a, a), '已勾选：改成 200%');
  assert.equal(said(fresh), '没勾选：不改，用默认的 100%');
  assert.equal(said(move), '没勾选：留在「甲」，还是 100%');
  assert.equal(said(move, a), '没勾选：留在「甲」，跟着这个职位变成 200%');
  assert.equal(said(move, move), '已勾选：换职位，导入后 150%');
  assert.equal(said(first), '没勾选：先不安排职位，还是 100%');
  // A position somebody has to stay on does not go.
  const gone = { subject: 'position', change: 'removed', id: A.id }, left = { subject: 'member', change: 'removed', id: 'codex' };
  assert.match(heldText(gone, pay, NOTHING_ACCEPTED)!, /先不删/);
  assert.match(heldText(left, pay, NOTHING_ACCEPTED)!, /留在/);
  assert.equal(heldText(gone, pay, ticked(move)), null);
  assert.equal(heldText({ ...gone, change: 'changed' }, pay, NOTHING_ACCEPTED), null);
});

test('pay: a preview with nothing but multipliers is imported only when one is ticked', () => {
  const a = position(A, 100, 200), move = member('codex', A, B, 100, 150, { wider: true });
  const seen = { duties: false, permissions: false };
  assert.equal(mayImport({ changes: [], pay: [a] }, seen, NOTHING_ACCEPTED, false), false);
  assert.equal(mayImport({ changes: [], pay: [a] }, seen, ticked(a), false), true);
  assert.deepEqual(toConfirm([], [a]), { duties: false, permissions: false, wider: 0 });
  assert.deepEqual(toConfirm([], [move]), { duties: false, permissions: true, wider: 1 }, 'who gets which position is confirmed as before');
  assert.equal(mayImport({ changes: [], pay: [move] }, seen, ticked(move), false), false);
  assert.equal(introOf([], [a]), '没有别的改动；另有 1 处工资系数，默认不改。确认之前什么都不会改。');
  assert.equal(introOf([], []), '和现在的组织架构一样，没有要改的。');
  assert.equal(PAY_TEXT.note, '默认不改工资系数，要改请逐行勾选。');
});

// ---- the real dialog -------------------------------------------------------------------------

const rename: OrgImportChange = { subject: 'department', change: 'added', id: 'dept_1', name: '一部', fields: [{ field: 'name', before: null, after: '一部', wider: false }] };
const answer: OrgCheckResponse = { revision: 3, changes: [rename], pay: [position(A, 100, 200), position(B, 150, 100)], diagnostics: [] };
const sent: OrgImportRequest[] = [];
let asked = 0;
let refuse = false;
const no = () => Promise.resolve({ ok: false as const, error: { kind: 'unavailable' as const } });
const adapter: OrgAdapter = {
  getOrg: () => Promise.resolve({ ok: true, value: FIXTURE_ORG_DEMO }), putOrg: no, getPresets: no, exportOrg: no, enforceable: false,
  checkOrg: () => Promise.resolve({ ok: true, value: answer }),
  importOrg: (body) => {
    sent.push(body);
    return Promise.resolve(refuse ? { ok: false, error: { kind: 'failed', code: 'REVISION_CONFLICT', error: { kind: 'http', status: 409, message: 'x' } as never } } : { ok: true, value: FIXTURE_ORG_DEMO });
  },
};
setOrgAdapter(adapter);
const container = document.createElement('div');
document.body.appendChild(container);
const app = createRoot(container as unknown as Element);
app.render(React.createElement(OrgTransfer, { enforced: false, dirty: false, nameOf: (id: string) => id, onImported: () => {} }));
await settle();
after(async () => { app.unmount(); await settle(); await vite.close(); });

const user = new User();
const all = (selector: string) => document.documentElement.querySelectorAll(selector);
const at = (id: string): PageElement => {
  const [found] = all(`[data-testid="${id}"]`);
  assert.ok(found, id);
  return found;
};
// The small page keeps `type` as an attribute only, and React asks the element.
type Box = PageElement & { checked?: boolean; type?: string };
const boxes = (): Box[] => at('org-import-pay').querySelectorAll('input') as Box[];
const accepted = () => [A, B].map(({ id }) => at(`org-import-pay-${id}`).getAttribute('data-accepted'));
async function open() {
  const input = at('org-import-file') as PageElement & { files?: File[]; type?: string; click?: () => void };
  input.type = 'file';
  // The system's window for choosing a file: the button behind the dialog opens it.
  input.click = () => { asked += 1; };
  input.files = [new File(['{}'], 'x.json')];
  input.dispatchEvent(new PageEvent('change'));
  for (let i = 0; i < 5; i++) await settle();
}
async function tick(n: number) {
  const box = boxes()[n];
  box.type = 'checkbox';
  box.checked = !box.checked;
  box.dispatchEvent(new PageEvent('click'));
  await settle();
}
afterEach(async () => {
  refuse = false;
  sent.length = 0;
  if (all('[data-testid="org-import-cancel"]').length) await user.mouse(at('org-import-cancel'));
  await settle();
});

test('pay: the dialog lists the rows apart, says the rule, and has ticked none of them', async () => {
  await open();
  const text = at('org-import-pay').textContent;
  for (const words of ['工资系数（2 处）', '默认不改工资系数，要改请逐行勾选', '从 100% 变成 200%', '从 150% 变成 100%', '没勾选：不改，保持 150%']) assert.ok(text.includes(words), words);
  assert.deepEqual(accepted(), ['false', 'false']);
  assert.deepEqual(boxes().map((box) => !!box.checked), [false, false]);
  await user.mouse(at('org-import-confirm'));
  assert.deepEqual(sent.map((body) => body.acceptPay), [[]], 'confirmed as it opened, it accepts nothing');
});

test('pay: a tick is for its own row, and is gone with the preview it was made in', async () => {
  await open();
  await tick(1);
  assert.deepEqual(accepted(), ['false', 'true']);
  assert.ok(at(`org-import-pay-${B.id}`).textContent.includes('已勾选：改成 100%'));
  await user.mouse(at('org-import-cancel'));
  await open();
  assert.deepEqual(accepted(), ['false', 'false'], 'opened again');
  await tick(0);
  refuse = true;
  await user.mouse(at('org-import-confirm'));
  for (let i = 0; i < 5; i++) await settle();
  assert.deepEqual(sent.map((body) => body.acceptPay), [[{ subject: 'position', id: A.id }]]);
  assert.deepEqual(accepted(), ['false', 'false'], 'compared again after a conflict');
});

test('pay: a key held down from elsewhere neither confirms nor reaches a tick; a fresh one confirms', async () => {
  await open();
  for (const key of ['Enter', ' ']) {
    at('org-import-changes').focus();
    await user.down(key);
    for (const target of [at('org-import-confirm'), boxes()[0]]) {
      target.focus();
      // What nobody stops is what a browser would act on: a tick is made when Space comes up.
      let heard = 0;
      const hear = () => { heard += 1; };
      for (const type of ['keydown', 'keyup']) target.addEventListener(type, hear);
      await user.keep(key, true);
      if (target === boxes()[0]) await user.up(key);
      for (const type of ['keydown', 'keyup']) target.removeEventListener(type, hear);
      assert.equal(heard, 0, `${JSON.stringify(key)} on ${target.localName}`);
    }
  }
  assert.deepEqual([sent.length, asked], [0, 0]);
  assert.deepEqual(accepted(), ['false', 'false']);
  at('org-import-confirm').focus();
  await user.tap('Enter');
  assert.equal(sent.length, 1);
});
