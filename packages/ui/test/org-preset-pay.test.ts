// A template never changes a salary multiplier in silence (block OT1): it is always asked first, every multiplier it
// would change has a tick of its own, none is ticked for the user, and what is not ticked stays. The sums against what
// the kernel does with an import, then every combination, then the real settings page mounted by React on the small page
// of fixtures/miniPage.ts. In a browser with the real kernel: scripts/verify-org-browser.py.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { after, beforeEach, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import React from 'react';
import type { OrgPayChange, OrgPreset, OrgSnapshot } from '@agent-office/shared';
import { PageEvent, User, openMiniPage, settle, type PageElement } from './fixtures/miniPage.ts';
import { applyPreset, draftOf, patchPosition, presetFits, presetPay, type OrgDraft } from '../src/components/org/orgDraft.ts';
import { payChanged, payKey, payOutcome, payRows, settlePay, type PayOrg } from '../src/components/org/orgPay.ts';
import { FIXTURE_ORG_DEMO, FIXTURE_ORG_PRESETS } from '../src/org/fixture.ts';

const USUAL = 100;
const pctOf = (org: PayOrg, id: string | null | undefined) => org.positions.find((p) => p.id === id)?.payMultiplierPct ?? USUAL;
const heldBy = (org: PayOrg, agentId: string) => org.members.find((m) => m.agentId === agentId)?.positionId ?? null;
const earns = (org: PayOrg, agentId: string) => pctOf(org, heldBy(org, agentId));

// The cases are the kernel's (crates/kernel/src/org/pay_tests.rs, which fails when they are out of date).
test('template pay: the page finds the rows the kernel finds, and a set of ticks comes to the same', () => {
  interface Short { positions: [string, string, number][]; members: [string, string | null][] }
  interface Case { old: Short; file: Short; pay: OrgPayChange[]; results: { accept: number[]; members: string[]; moved: number[]; positions: number }[] }
  const cases = JSON.parse(readFileSync(new URL('fixtures/org-pay-cases.json', import.meta.url), 'utf8')) as Case[];
  for (const { old, file, pay, results } of cases) {
    // A template leaves every member its row; a file may have none, which is the same as no position.
    const [now, next] = [old, file].map((org) => ({
      positions: org.positions.map(([id, name, payMultiplierPct]) => ({ id, name, payMultiplierPct })),
      members: [...org.members, ...[...old.members, ...file.members].filter(([id], i, all) => all.findIndex(([x]) => x === id) === i && !org.members.some(([x]) => x === id)).map(([id]): [string, null] => [id, null])]
        .map(([agentId, positionId]) => ({ agentId, positionId })),
    }));
    const bare = (rows: OrgPayChange[]) => rows.map(({ wider: _, change, ...row }) => (row.subject === 'member' ? row : { ...row, change }))
      .sort((a, b) => (payKey(a as OrgPayRowLike) < payKey(b as OrgPayRowLike) ? -1 : 1));
    assert.deepEqual(bare(payRows(now, next)), bare(pay), JSON.stringify({ old, file }));
    for (const { accept, members, moved, positions } of results) {
      const yes = new Set(accept.map((i) => payKey(pay[i])));
      const after = settlePay(now, next, yes), where = JSON.stringify({ old, file, accept });
      assert.equal(after.positions.filter((p) => p.payMultiplierPct !== pctOf(now, p.id)).length, positions, where);
      assert.deepEqual(now.members.map((m) => m.agentId).filter((id) => earns(now, id) !== earns(after, id)).sort(), members, where);
      assert.deepEqual(pay.flatMap((row, i) => (row.subject === 'member' && heldBy(after, row.id) === heldBy(next, row.id) ? [i] : [])), moved, where);
    }
  }
  assert.ok(cases.length >= 40);
});
type OrgPayRowLike = { subject: 'position' | 'member'; id: string };

const demo = FIXTURE_ORG_DEMO as OrgSnapshot;
const OWN = 'pos_00000000000000aa';
const NOW = [USUAL, 50, 150, 300];
/** The demo organization with a position of the user's own, `own` percent, held by `m1`, and the template's positions at `pct`. */
function office(pct: number, own: number): OrgDraft {
  const draft = draftOf(demo);
  const staff = draft.positions.find((p) => p.id === 'pos.staff')!;
  return {
    ...draft,
    positions: [...draft.positions.map((p) => ({ ...p, payMultiplierPct: pct })), { ...structuredClone(staff), id: OWN, name: '顾问', payMultiplierPct: own }],
    members: [...draft.members, { agentId: 'm1', positionId: OWN, departmentId: null, reportsTo: null, personalDuty: '', limits: {} }],
  };
}
/** The three templates as they are (100% everywhere), and each with other numbers and one more position. */
const templates: OrgPreset[] = FIXTURE_ORG_PRESETS.presets.flatMap((preset) => {
  const other = structuredClone(preset);
  other.document.positions.forEach((p, i) => { p.payMultiplierPct = [200, USUAL, 80, 300, 50][i]; });
  other.document.positions.push({ ...structuredClone(other.document.positions[0]), id: 'pos_00000000000000bb', name: '新来的', payMultiplierPct: 250, sortOrder: 99 });
  return [preset, other];
});

test('template pay: whatever is stored and whatever the template says, a multiplier without its tick stays, one by one', () => {
  let [kept, changed, sets] = [0, 0, 0];
  for (const template of templates) for (const pct of NOW) for (const own of NOW) {
    const draft = office(pct, own);
    const pay = presetPay(draft, template);
    const everybody = draft.members.map((m) => m.agentId);
    const inTemplate = new Map(template.document.positions.map((p) => [p.id, p.payMultiplierPct]));
    // Every multiplier the template has another number for is a row, and so is everybody who would lose one.
    assert.deepEqual(pay.filter((r) => r.subject === 'position').map((r) => r.id).sort(), [...inTemplate].filter(([id, to]) => to !== pctOf(draft, id)).map(([id]) => id).sort());
    for (const id of everybody) if (!inTemplate.has(heldBy(draft, id) ?? '') && earns(draft, id) !== USUAL) assert.ok(pay.some((r) => r.subject === 'member' && r.id === id), id);
    assert.deepEqual(applyPreset(draft, template), applyPreset(draft, template, new Set()), 'nothing is accepted unless said');
    for (let ticks = 0; ticks < 2 ** pay.length; ticks++) {
      const yes = new Set(pay.filter((_, i) => ticks >> i & 1).map(payKey));
      const after = applyPreset(draft, template, yes);
      const where = JSON.stringify({ template: template.key, pct, own, yes: [...yes] });
      sets += 1;
      for (const p of after.positions) {
        const to = yes.has(`position:${p.id}`) ? inTemplate.get(p.id) : pctOf(draft, p.id);
        assert.equal(p.payMultiplierPct, to, `${where} ${p.id}`);
        if (to === pctOf(draft, p.id)) kept += 1; else changed += 1;
      }
      const told = payChanged(pay, yes);
      for (const id of everybody) {
        if (earns(after, id) === earns(draft, id)) continue;
        // Another salary comes from the member's own tick, or from that of the position it stays on; and the page said so.
        assert.ok(yes.has(`member:${id}`) || yes.has(`position:${heldBy(after, id)}`), `${where} ${id}`);
        assert.ok(told.members.has(id), `${where} ${id}`);
      }
      if (!yes.size) assert.deepEqual(everybody.map((id) => earns(after, id)), everybody.map((id) => earns(draft, id)), where);
      assert.equal(presetFits(after), true, where);
      // Everything else is the template's.
      const rest = (list: OrgDraft['positions']) => list.map(({ payMultiplierPct: _, ...p }) => p);
      assert.deepEqual(rest(after.positions.slice(0, inTemplate.size)), rest(template.document.positions), where);
      assert.deepEqual([after.rules, after.departments, after.revision], [template.document.rules, template.document.departments, draft.revision]);
    }
  }
  assert.ok(kept > 1000 && changed > 1000 && sets > 1000, JSON.stringify({ kept, changed, sets }));
});

test('template pay: a position that stays for a member must fit beside the template', () => {
  const small = FIXTURE_ORG_PRESETS.presets.find((p) => p.key === 'small')!;
  const draft = patchPosition(office(USUAL, 150), OWN, { name: ` ${small.document.positions[0].name}` });
  const [row] = presetPay(draft, small).filter((r) => r.id === 'm1');
  assert.deepEqual(payOutcome(row, [row], new Set()), { pct: 150, moves: false });
  assert.equal(presetFits(applyPreset(draft, small)), false, 'two of one name');
  assert.equal(presetFits(applyPreset(draft, small, new Set([payKey(row)]))), true);
});

// ---- the real page ---------------------------------------------------------------------------

const root = fileURLToPath(new URL('../', import.meta.url));
const { createServer } = await import(pathToFileURL(join(root, 'node_modules/vite/dist/node/index.js')).href);
const vite = await createServer({
  root, configFile: false, logLevel: 'error', esbuild: { jsx: 'automatic' },
  server: { middlewareMode: true, hmr: false, watch: null }, optimizeDeps: { noDiscovery: true, include: [] },
});
const { window, document } = openMiniPage();
Object.assign(window, { setInterval, clearInterval, setTimeout, clearTimeout });
Object.assign(document.documentElement, { dataset: {}, classList: { toggle() {} } });
Object.assign(globalThis, { ResizeObserver: class { observe() {} unobserve() {} disconnect() {} } });
const { createRoot } = await import('react-dom/client');
const { useOrgStore } = await vite.ssrLoadModule('/src/org/store.ts');
const { OrgSettingsTab } = await vite.ssrLoadModule('/src/components/org/OrgSettingsTab.tsx');

const plainPage: OrgSnapshot = { ...demo, departments: [], members: demo.members.filter((m) => m.positionId === 'pos.staff').map((m) => ({ ...m, departmentId: null })) };
const paid = (pct: number, revision = demo.revision): OrgSnapshot =>
  ({ ...plainPage, revision, positions: demo.positions.map((p) => (p.id === 'pos.staff' ? { ...p, payMultiplierPct: pct } : p)) });
let saves: { positions: { id: string; payMultiplierPct: number }[] }[] = [];
const container = document.createElement('div');
document.body.appendChild(container);
const app = createRoot(container as unknown as Element);
after(async () => { app.unmount(); await settle(); await vite.close(); });

const user = new User();
const find = (id: string): PageElement | undefined => container.querySelectorAll(`[data-testid="${id}"]`)[0];
const at = (id: string): PageElement => { const el = find(id); assert.ok(el, id); return el; };
async function show(org: OrgSnapshot) {
  useOrgStore.setState({
    status: 'ready', org, presets: FIXTURE_ORG_PRESETS.presets, enforceable: false, load: () => Promise.resolve(), loadPresets: () => Promise.resolve(),
    save: (body: (typeof saves)[number]) => { saves.push(body); return Promise.resolve({ ok: true, org }); },
  });
  await settle();
}
beforeEach(async () => {
  saves = [];
  app.render(React.createElement(OrgSettingsTab));
  await settle();
  if (find('org-discard')) await user.mouse(at('org-discard'));
  if (find('org-preset-no')) await user.mouse(at('org-preset-no'));
});
async function tick(id: string) {
  const [box] = at(id).querySelectorAll('input') as (PageElement & { checked?: boolean; type?: string })[];
  box.type = 'checkbox';
  box.checked = !box.checked;
  box.dispatchEvent(new PageEvent('click'));
  await settle();
}
const staffPct = () => saves.at(-1)!.positions.find((p) => p.id === 'pos.staff')!.payMultiplierPct;

test('template page: no template is taken without a yes, whether it takes something away, changes a salary or neither', async () => {
  for (const [name, org] of [['takes nothing', plainPage], ['changes a salary', paid(150)], ['takes positions away', demo]] as const) {
    await show(org);
    for (const { key } of FIXTURE_ORG_PRESETS.presets) {
      await user.mouse(at(`org-preset-${key}`));
      assert.ok(find('org-preset-confirm'), `${name}, ${key}: asked`);
      assert.equal(find('org-save-bar'), undefined, `${name}, ${key}: nothing is changed yet`);
      assert.equal(!!find('org-preset-pay'), name === 'changes a salary', `${name}, ${key}: the salaries only when one would change`);
      await user.mouse(at('org-preset-no'));
      assert.equal(find('org-preset-confirm'), undefined);
      assert.equal(document.activeElement, at(`org-preset-${key}`), 'focus is back on the template');
    }
  }
  // With edits that are not saved, too.
  await show(plainPage);
  await user.mouse(at('org-position-add'));
  await user.mouse(at('org-preset-standard'));
  assert.ok(find('org-preset-confirm'));
  assert.match(at('org-save-bar').textContent, /有改动还没有保存/);
});

test('template page: a multiplier is a row that says both numbers, unticked, and only its tick changes it', async () => {
  await show(paid(150));
  await user.mouse(at('org-preset-standard'));
  const row = at('org-preset-pay-pos.staff');
  assert.equal(row.getAttribute('data-accepted'), 'false');
  for (const words of ['职位「员工」', '现在 150% · 模板里 100%', '没勾选：不改，保持 150%']) assert.ok(row.textContent.includes(words), words);
  assert.equal(at('org-preset-pay-count').textContent, '按现在的勾选：工资系数都不变。');
  await user.mouse(at('org-preset-yes'));
  await user.mouse(at('org-save'));
  assert.equal(staffPct(), 150, 'not ticked');
  await user.mouse(at('org-preset-standard'));
  await tick('org-preset-pay-pos.staff');
  assert.ok(at('org-preset-pay-pos.staff').textContent.includes('已勾选：改成 100%'));
  await user.mouse(at('org-preset-yes'));
  await user.mouse(at('org-save'));
  assert.equal(staffPct(), 100, 'ticked');
});

test('template page: a tick is gone with the comparison it was made in', async () => {
  await show(paid(150));
  const accepted = () => at('org-preset-pay-pos.staff').getAttribute('data-accepted');
  await user.mouse(at('org-preset-standard'));
  await tick('org-preset-pay-pos.staff');
  assert.equal(accepted(), 'true');
  await user.mouse(at('org-preset-small'));
  assert.equal(accepted(), 'false', 'another template');
  await tick('org-preset-pay-pos.staff');
  await show(paid(200, demo.revision + 1));
  assert.equal(accepted(), 'false', 'changed elsewhere');
  assert.ok(at('org-preset-pay-pos.staff').textContent.includes('现在 200%'));
  await tick('org-preset-pay-pos.staff');
  await user.mouse(at('org-preset-no'));
  await user.mouse(at('org-preset-small'));
  assert.equal(accepted(), 'false', 'opened again');
});
