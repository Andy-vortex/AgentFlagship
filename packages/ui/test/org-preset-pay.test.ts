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
import type { OrgPayChange, OrgPreset, OrgSnapshot, PutOrgRequest } from '@agent-office/shared';
import { PageEvent, User, installGuardClock, openMiniPage, settle, type PageElement } from './fixtures/miniPage.ts';
import { applyPreset, draftOf, patchPosition, presetFits, presetPay, typePay, type OrgDraft } from '../src/components/org/orgDraft.ts';
import { PAY_TEXT, payChanged, payKey, payOutcome, payRows, settlePay, type PayOrg } from '../src/components/org/orgPay.ts';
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
      // Gone by its id and back under its name: compared with the one it was.
      const was = (p: { id: string; name: string }) => now.positions.some((x) => x.id === p.id) ? p.id
        : now.positions.find((x) => x.name === p.name && !next.positions.some((n) => n.id === x.id))?.id;
      assert.equal(after.positions.filter((p) => p.payMultiplierPct !== pctOf(now, was(p))).length, positions, where);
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
  const staff = demo.positions.find((p) => p.id === 'pos.staff')!;
  return draftOf({
    ...demo,
    positions: [...demo.positions.map((p) => ({ ...p, payMultiplierPct: pct })), { ...staff, id: OWN, name: '顾问', payMultiplierPct: own, sortOrder: 50 }],
    members: [...demo.members, { ...demo.members[0], agentId: 'm1', positionId: OWN, departmentId: null, reportsTo: null }],
  });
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

test('template pay: a multiplier typed and not saved holds nobody back on a position that goes', () => {
  const draft = typePay(office(USUAL, USUAL), OWN, '130');
  const preset = templates[0];
  assert.deepEqual(presetPay(draft, preset).filter((r) => r.id === 'm1'), [], 'compared with what is saved, m1 earns the same afterwards');
  const after = applyPreset(draft, preset);
  assert.equal(heldBy(after, 'm1'), null);
  assert.equal(after.positions.some((p) => p.id === OWN), false);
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
const guard = installGuardClock(document);
Object.assign(window, { setInterval, clearInterval, setTimeout, clearTimeout });
Object.assign(document.documentElement, { dataset: {}, classList: { toggle() {} } });
Object.assign(globalThis, { ResizeObserver: class { observe() {} unobserve() {} disconnect() {} } });
const { createRoot } = await import('react-dom/client');
const { useOrgStore } = await vite.ssrLoadModule('/src/org/store.ts');
const { OrgSettingsTab } = await vite.ssrLoadModule('/src/components/org/OrgSettingsTab.tsx');

const plainPage: OrgSnapshot = { ...demo, departments: [], members: demo.members.filter((m) => m.positionId === 'pos.staff').map((m) => ({ ...m, departmentId: null })) };
const paid = (pct: number, revision = demo.revision): OrgSnapshot =>
  ({ ...plainPage, revision, positions: demo.positions.map((p) => (p.id === 'pos.staff' ? { ...p, payMultiplierPct: pct } : p)) });
let saves: PutOrgRequest[] = [];
/** What the service answers to a save; null: saved. */
let answer: unknown = null;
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
    save: (body: PutOrgRequest) => { saves.push(body); return Promise.resolve(answer ?? { ok: true, org }); },
  });
  await settle();
}
beforeEach(async () => {
  saves = [];
  answer = null;
  app.render(React.createElement(OrgSettingsTab));
  await settle();
  if (find('org-discard')) await user.mouse(at('org-discard'));
  if (find('org-preset-no')) await user.mouse(at('org-preset-no'));
});
const focused = () => document.activeElement.getAttribute('data-testid');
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
      assert.equal(focused(), `org-preset-${key}`, 'focus is back on the template');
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
  await guard.click(at('org-preset-yes'));
  await user.mouse(at('org-save'));
  assert.equal(staffPct(), 150, 'not ticked');
  await user.mouse(at('org-preset-standard'));
  await tick('org-preset-pay-pos.staff');
  assert.ok(at('org-preset-pay-pos.staff').textContent.includes('已勾选：改成 100%'));
  await guard.click(at('org-preset-yes'));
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

/** The page's own multipliers, by position, of the last save, and the rows it says the user agreed to. */
const sentPct = () => Object.fromEntries(saves.at(-1)!.positions.map((p) => [p.id, p.payMultiplierPct]));
const sentYes = () => (saves.at(-1)!.payChanges ?? []).map((c) => [c.positionId, c.from, c.to]);
const directorAt = (pct: number, revision = demo.revision): OrgSnapshot =>
  ({ ...plainPage, revision, positions: demo.positions.map((p) => (p.id === 'pos.director' ? { ...p, payMultiplierPct: pct } : p)) });
const typeIn = (id: string, text: string) => user.write(at(id), text);
const field = (id: string) => at(id).value || at(id).getAttribute('value');

test('unsaved steps: one template on another, and a template over a deleted position, still compare with what is saved', async () => {
  for (const [name, before] of [
    ['two templates', async () => { await user.mouse(at('org-preset-small')); await guard.click(at('org-preset-yes')); }],
    ['deleted first', async () => { await user.mouse(at('org-position-pos.director')); await user.mouse(at('org-position-remove')); }],
  ] as const) {
    for (const ticked of [false, true]) {
      await show(directorAt(150));
      await before();
      assert.equal(find('org-position-pos.director'), undefined, `${name}: gone`);
      await user.mouse(at('org-preset-standard'));
      assert.match(at('org-preset-pay-pos.director').textContent, /现在 150% · 模板里 100%.*没勾选：不改，保持 150%/, name);
      if (ticked) await tick('org-preset-pay-pos.director');
      await guard.click(at('org-preset-yes'));
      await user.mouse(at('org-save'));
      assert.equal(sentPct()['pos.director'], ticked ? 100 : 150, name);
      assert.deepEqual(sentYes(), ticked ? [['pos.director', 150, 100]] : [], name);
    }
  }
});

test('ticks: the one that is ticked and no other, and nothing is confirmed by the focus', async () => {
  const org: OrgSnapshot = { ...plainPage, positions: demo.positions.map((p, i) => ({ ...p, payMultiplierPct: 110 + 10 * i })) };
  for (const { id, payMultiplierPct } of org.positions) {
    await show(org);
    await user.mouse(at('org-preset-standard'));
    assert.equal(focused(), 'org-preset-standard', 'the button to confirm does not take the focus');
    await tick(`org-preset-pay-${id}`);
    for (const p of org.positions) assert.equal(at(`org-preset-pay-${p.id}`).getAttribute('data-accepted'), String(p.id === id), `${id}: ${p.id}`);
    await guard.click(at('org-preset-yes'));
    await user.mouse(at('org-save'));
    assert.deepEqual(sentPct(), Object.fromEntries(org.positions.map((p) => [p.id, p.id === id ? 100 : p.payMultiplierPct])));
    assert.deepEqual(sentYes(), [[id, payMultiplierPct, 100]]);
  }
});

test('position editor: typing changes this position and says so', async () => {
  await show(directorAt(150));
  await user.mouse(at('org-position-pos.director'));
  assert.equal(find('org-position-pay-changed'), undefined);
  await typeIn('org-position-pay', '120');
  assert.equal(at('org-position-pay-changed').textContent, '已改动，还没有保存：现在是 150%。');
  await user.mouse(at('org-save'));
  assert.deepEqual(sentPct(), { ...Object.fromEntries(demo.positions.map((p) => [p.id, p.payMultiplierPct])), 'pos.director': 120 });
  assert.deepEqual(sentYes(), [['pos.director', 150, 120]]);
  // A template replaces what is not saved, and says that first.
  await typeIn('org-position-pay', '120');
  await user.mouse(at('org-preset-standard'));
  assert.match(at('org-preset-drops').textContent, /还没保存的工资系数改动会一起换掉：「总监」150% → 120%/);
});

test('position editor: made anew under a deleted one\'s name, it says whose multiplier it has', async () => {
  await show(directorAt(150));
  await user.mouse(at('org-position-pos.director'));
  assert.equal(find('org-position-pay-same'), undefined);
  await user.mouse(at('org-position-remove'));
  await user.mouse(at('org-position-add'));
  assert.equal(find('org-position-pay-same'), undefined, 'a new one');
  await typeIn('org-position-name', '总监');
  assert.equal(at('org-position-pay-same').textContent, PAY_TEXT.sameName);
  assert.equal(field('org-position-pay'), '150');
  await typeIn('org-position-name', '总监2');
  assert.equal(find('org-position-pay-same'), undefined, 'another name');
});

/** plainPage with its first two members on 总监 at 150%. */
const directors = (): [OrgSnapshot, string, string] => {
  const org = directorAt(150), [a, b] = org.members.map((m) => m.agentId);
  return [{ ...org, members: org.members.map((m) => ([a, b].includes(m.agentId) ? { ...m, positionId: 'pos.director' } : m)) }, a, b];
};
async function assign(agentId: string, positionId: string) {
  const box = at(`org-member-${agentId}`);
  box.value = positionId;
  box.dispatchEvent(new PageEvent('change'));
  await settle();
}

test('members: whom a deleted or another position gives another multiplier is told so, from what to what, and nothing is asked', async () => {
  const [org, a, b] = directors();
  await show(org);
  await user.mouse(at('org-position-pos.director'));
  await user.mouse(at('org-position-remove'));
  for (const id of [a, b]) assert.match(at(`org-position-remove-pay-${id}`).textContent, /：工资系数从 150% 变成 100%$/);
  assert.equal(find(`org-member-pay-${a}`), undefined, 'not deleted yet');
  await guard.click(at('org-position-remove-yes'));
  await user.mouse(at('org-position-add'));
  await typeIn('org-position-name', '总监2');
  const made = container.querySelectorAll('button').map((x) => x.getAttribute('data-testid') ?? '').find((x) => x.startsWith('org-position-pos_'))!;
  await assign(a, made.slice('org-position-'.length));
  for (const id of [a, b]) {
    assert.equal(at(`org-member-pay-${id}`).textContent, '保存后工资系数从 150% 变成 100%');
    assert.equal(at(`org-member-${id}`).getAttribute('aria-describedby'), at(`org-member-pay-${id}`).getAttribute('id'));
  }
  assert.equal(container.querySelectorAll('[data-testid]').filter((x) => x.getAttribute('data-testid')!.startsWith('org-member-pay-')).length, 2, 'nobody else');
  await user.mouse(at('org-save'));
  assert.equal(saves.length, 1, 'said, not asked');
  // Whose multiplier stays has no line.
  await show(directorAt(150));
  await user.mouse(at('org-position-pos.staff'));
  await user.mouse(at('org-position-remove'));
  assert.ok(find('org-position-remove-confirm'));
  assert.equal(find(`org-position-remove-pay-${a}`), undefined);
});

test('members: the question before a position is deleted names only who holds it, whoever else is about to earn another', async () => {
  const [org, a, b] = directors();
  const c = demo.members.map((m) => m.agentId).find((id) => id !== a && id !== b)!;
  const members = [...org.members, { ...plainPage.members[0], agentId: c }];
  await show({ ...org, members, positions: org.positions.map((p) => (p.id === 'pos.manager' ? { ...p, payMultiplierPct: 200 } : p)) });
  await assign(c, 'pos.manager');
  assert.equal(at(`org-member-pay-${c}`).textContent, '保存后工资系数从 100% 变成 200%', 'not saved yet');
  await user.mouse(at('org-position-pos.director'));
  await user.mouse(at('org-position-remove'));
  const named = at('org-position-remove-confirm').querySelectorAll('[data-testid]').map((x) => x.getAttribute('data-testid')!).filter((x) => x.startsWith('org-position-remove-pay-'));
  assert.deepEqual(named.sort(), [a, b].map((id) => `org-position-remove-pay-${id}`).sort());
});

test('position editor: what is not a whole number of digits is refused as it stands, never made into another number', async () => {
  for (const text of ['10.5', '-60', '+60', '1 20', '１２０', '120%', '一百', '1e2', '0120', '49', '301', '1000', '']) {
    await show(directorAt(150));
    await user.mouse(at('org-position-pos.director'));
    await typeIn('org-position-pay', text);
    assert.equal(field('org-position-pay') ?? '', text, 'what was typed stays');
    assert.equal(at('org-position-pay').getAttribute('aria-invalid'), 'true', text);
    assert.ok(at('org-position-editor').textContent.includes(PAY_TEXT.form), text);
    await user.mouse(at('org-save'));
    assert.match(at('org-save-bar').textContent, /没有保存/, text);
    assert.deepEqual(saves, [], text);
    await user.mouse(at('org-discard'));
  }
  for (const [text, pct] of [[' 120 ', 120], ['50', 50], ['300', 300]] as const) {
    await show(directorAt(150));
    await user.mouse(at('org-position-pos.director'));
    await typeIn('org-position-pay', text);
    await user.mouse(at('org-save'));
    assert.equal(sentPct()['pos.director'], pct, text);
  }
});

test('conflict: a multiplier saved elsewhere meanwhile is told, and overwritten only by its tick', async () => {
  for (const typed of [null, '120']) for (const ticked of [false, true]) {
    const where = JSON.stringify({ typed, ticked });
    await show(directorAt(100));
    await user.mouse(at('org-position-pos.director'));
    if (typed) await typeIn('org-position-pay', typed);
    await typeIn('org-position-name', '主任');
    await show(directorAt(200, demo.revision + 1));
    const mine = typed ? 120 : 100;
    assert.match(at('org-elsewhere-pay-pos.director').textContent, new RegExp(`现在 200% · 我的 ${mine}%`), where);
    assert.equal(at('org-elsewhere-pay-pos.director').getAttribute('data-accepted'), 'false', where);
    if (ticked) await tick('org-elsewhere-pay-pos.director');
    await guard.click(at('org-keep-mine'));
    assert.equal(find('org-elsewhere'), undefined, where);
    await user.mouse(at('org-save'));
    assert.equal(saves.at(-1)!.revision, demo.revision + 1);
    assert.equal(saves.at(-1)!.positions.find((p) => p.id === 'pos.director')!.name, '主任', 'the rest is mine');
    assert.equal(sentPct()['pos.director'], ticked ? mine : 200, where);
    assert.deepEqual(sentYes(), ticked ? [['pos.director', 200, mine]] : [], where);
  }
  // Changed elsewhere, but not this multiplier: the yes still holds and nothing is asked again.
  await show(directorAt(150));
  await user.mouse(at('org-position-pos.director'));
  await typeIn('org-position-pay', '120');
  await show(directorAt(150, demo.revision + 1));
  assert.ok(find('org-elsewhere'));
  assert.equal(find('org-elsewhere-pay'), undefined);
  await guard.click(at('org-keep-mine'));
  await user.mouse(at('org-save'));
  assert.deepEqual(sentYes(), [['pos.director', 150, 120]]);
});

test('conflict: a save refused for it says nothing was agreed, and why saving is off', async () => {
  await show(directorAt(150));
  await user.mouse(at('org-position-pos.director'));
  await typeIn('org-position-name', '主任');
  assert.equal(at('org-save').getAttribute('aria-describedby'), null);
  answer = { ok: false, reason: 'conflict' };
  await user.mouse(at('org-save'));
  assert.equal(saves.at(-1)!.payChanges, undefined, 'no row: nobody ticked one');
  await show(directorAt(200, demo.revision + 1));
  assert.equal(at('org-elsewhere-pay-pos.director').getAttribute('data-accepted'), 'false');
  assert.ok(at('org-save').hasAttribute('disabled'));
  const why = container.querySelectorAll('p').find((p) => p.getAttribute('id') === at('org-save').getAttribute('aria-describedby'));
  assert.equal(why?.textContent, `没有保存：组织架构刚在别处被改过。${PAY_TEXT.clashRows}`);
  // Without a multiplier among it there is no row to choose.
  await show(directorAt(150, demo.revision + 2));
  assert.ok(at('org-save-bar').textContent.includes(PAY_TEXT.clash));
  await guard.click(at('org-keep-mine'));
  assert.equal(at('org-save').getAttribute('aria-describedby'), null);
  assert.equal(at('org-save').hasAttribute('disabled'), false);
});

test('conflict: ticks go with the numbers they were made beside', async () => {
  await show(directorAt(100));
  await user.mouse(at('org-position-pos.director'));
  await typeIn('org-position-pay', '120');
  await show(directorAt(200, demo.revision + 1));
  await tick('org-elsewhere-pay-pos.director');
  await show(directorAt(250, demo.revision + 2));
  assert.match(at('org-elsewhere-pay-pos.director').textContent, /现在 250% · 我的 120%/);
  assert.equal(at('org-elsewhere-pay-pos.director').getAttribute('data-accepted'), 'false');
});

test('a refusal by the service says which multiplier it was, and keeps the draft', async () => {
  await show(directorAt(150));
  await user.mouse(at('org-position-pos.director'));
  await typeIn('org-position-name', '主任');
  answer = { ok: false, reason: 'payNotConfirmed', differences: [{ positionId: 'pos.director', name: '主任', stored: 200, requested: 150 }] };
  await user.mouse(at('org-save'));
  assert.match(at('org-save-bar').textContent, /没有保存.*「主任」现在是 200%，会变成 150%/);
  assert.equal(field('org-position-name'), '主任');
});

test('a refusal by the service is not answered by the page: one click is one save, and the next one says yes to nothing', async () => {
  await show(directorAt(150));
  await user.mouse(at('org-position-pos.director'));
  await typeIn('org-position-name', '主任');
  answer = { ok: false, reason: 'payNotConfirmed', differences: [{ positionId: 'pos.director', name: '主任', stored: 200, requested: 150 }] };
  await user.mouse(at('org-save'));
  // What the store has read again by then.
  await show(directorAt(200, demo.revision + 1));
  await settle();
  assert.deepEqual([saves.length, sentYes()], [1, []], 'sent by the click, and not again');
  assert.equal(at('org-elsewhere-pay-pos.director').getAttribute('data-accepted'), 'false', 'the user is asked');
  answer = null;
  await guard.click(at('org-keep-mine'));
  assert.equal(saves.length, 1, 'keeping one\'s own saves nothing yet');
  await user.mouse(at('org-save'));
  assert.deepEqual([saves.length, sentPct()['pos.director'], sentYes()], [2, 200, []]);
});
