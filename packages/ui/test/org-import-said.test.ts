// What the page says after an import (block R2b-F): every fault of a refusal in the kernel's words, with the names in them,
// and "nothing changed" when nothing did. The real settings page over the real client, down to the answer of the local
// service, on the small page of fixtures/miniPage.ts. The kernel's side: crates/kernel/src/org/{pay,transfer}_tests.rs.
import assert from 'node:assert/strict';
import { join } from 'node:path';
import { after, afterEach, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import React from 'react';
import type { OrgCheckResponse, OrgProblem } from '@agent-office/shared';
import { ORG_LIMITS } from '@agent-office/shared/org';
import { PageEvent, User, installGuardClock, openMiniPage, settle, type PageElement } from './fixtures/miniPage.ts';
import { applyPreset, draftOf, patchPosition, presetFits, presetPay, type OrgDraft } from '../src/components/org/orgDraft.ts';
import { faultText } from '../src/components/org/orgImport.ts';
import { PAY_TEXT, payKey, presetClashes } from '../src/components/org/orgPay.ts';
import { ORG_TEXT } from '../src/components/org/orgText.ts';
import { FIXTURE_ORG_DEMO, FIXTURE_ORG_PRESETS } from '../src/org/fixture.ts';

const nameOf = (id: string) => `<${id}>`;
const demo = { ...FIXTURE_ORG_DEMO, enforced: false };

test('a fault is told as the kernel words it, its row once', () => {
  const said = (path: string, message: string) => faultText({ path, message }, nameOf);
  assert.equal(said('positions[2].name', '第 3 个职位「甲」和第 1 个职位重名了'), '第 3 个职位「甲」和第 1 个职位重名了。');
  assert.equal(said('departments[1].name', '第 2 个部门「一部」和第 1 个部门重名了'), '第 2 个部门「一部」和第 1 个部门重名了。');
  assert.equal(said('positions[2].rank', '应在 1 到 9 之间'), '第 3 个职位的“职级”：应在 1 到 9 之间。');
  assert.equal(said('members[0].reportsTo', '不能汇报给自己'), '第 1 位成员的“汇报给”：不能汇报给自己。');
  // Another row at the start of the words is not this one's place.
  assert.equal(said('positions[2].rank', '第 1 个职位也是'), '第 3 个职位的“职级”：第 1 个职位也是。');
  assert.equal(said('acceptPay', '成员 codex 的工资系数没勾'), '成员 codex 的工资系数没勾。');
  // Who is called something else on the page than in the kernel's words is told by both names.
  const members = [{ id: 'codex', name: 'Codex CLI' }, { id: 'claude', name: '<claude>' }];
  assert.equal(faultText({ path: 'acceptPay', message: '成员 Codex CLI、<claude> 的工资系数没勾', members }, nameOf),
    '成员 Codex CLI、<claude> 的工资系数没勾。（Codex CLI 就是「<codex>」）');
});

test('back pay: the page says it goes by the multiplier of the moment it is paid', () => {
  assert.match(PAY_TEXT.effect, /按他当时职位的系数算；没发成、后来补发的，按补发那一刻的系数算。/);
});

test('a template that does not fit names the members, their position and what is in the way', () => {
  const small = FIXTURE_ORG_PRESETS.presets.find((p) => p.key === 'small')!;
  const own = (i: number) => `pos_${String(i).padStart(16, '0')}`;
  const office = (count: number, name: (i: number) => string): OrgDraft => {
    const draft = draftOf(demo);
    const like = draft.positions[0];
    const mine = Array.from({ length: count }, (_, i) => ({ ...like, id: own(i), name: name(i), payMultiplierPct: 150 }));
    // The template's own positions are there already, held by nobody: one of its name is then another one.
    const positions = [...draft.positions, ...mine];
    const members = mine.map((p, i) => ({ agentId: `m${i}`, positionId: p.id, departmentId: null, reportsTo: null, personalDuty: '', limits: {} }));
    return { ...draft, positions, members, saved: positions.map(({ id, name, payMultiplierPct }) => ({ id, name, payMultiplierPct })) };
  };
  const first = small.document.positions[0].name;
  const max = ORG_LIMITS.positions.max, room = max - small.document.positions.length;
  const twins = patchPosition(office(2, (i) => `自己${i}`), own(1), { name: ` ${first} ` });
  assert.deepEqual(presetClashes(applyPreset(twins, small), small.document.positions, nameOf),
    [`成员 <m1> 的工资系数没勾，要留在现在的职位「${first}」上，但模板里另有一个职位也叫「${first}」，重名了。勾上 <m1> 的工资系数，再换。`]);
  const crowd = office(room + 1, (i) => `自己${i}`);
  const [said, ...more] = presetClashes(applyPreset(crowd, small), small.document.positions, nameOf);
  assert.deepEqual(more, []);
  assert.ok(said?.startsWith(`模板里有 ${max - room} 个职位，没勾工资系数的成员还要留住 ${room + 1} 个：「自己0」（<m0>）、「自己1」（<m1>）`), said);
  assert.ok(said.endsWith(`加起来 ${max + 1} 个，最多 ${max} 个。至少让其中 1 个不用留：把括号里的成员都勾上，再换。`), said);
  // It has something to say exactly when the template does not fit, and doing what it says is enough.
  for (const draft of [twins, crowd, office(room, (i) => `自己${i}`), patchPosition(office(room + 2, (i) => `自己${i}`), own(0), { name: first })]) {
    const rows = presetPay(draft, small).filter((r) => r.subject === 'member');
    for (const ticks of [[], rows.slice(0, 1), rows.slice(1), rows]) {
      const next = applyPreset(draft, small, new Set(ticks.map(payKey)));
      assert.equal(presetClashes(next, small.document.positions, nameOf).length === 0, presetFits(next));
    }
    assert.equal(presetFits(applyPreset(draft, small, new Set(rows.map(payKey)))), true);
  }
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
Object.assign(globalThis, { ResizeObserver: class { observe() {} unobserve() {} disconnect() {} }, MutationObserver: class { observe() {} disconnect() {} } });
const { createRoot } = await import('react-dom/client');
const { createHttpOrgAdapter, setOrgAdapter } = await vite.ssrLoadModule('/src/org/api.ts');
const { useOrgStore } = await vite.ssrLoadModule('/src/org/store.ts');
const { OrgSettingsTab } = await vite.ssrLoadModule('/src/components/org/OrgSettingsTab.tsx');

const refusal = (...problems: OrgProblem[]) =>
  ({ status: 400, body: { error: problems.map((p) => p.message).join('；'), code: 'INVALID_ORG', path: problems[0].path, problems } });
const preview: OrgCheckResponse = {
  revision: demo.revision, diagnostics: [],
  changes: [{ subject: 'department', change: 'added', id: 'dept_1', name: '一部', fields: [{ field: 'name', before: null, after: '一部', wider: false }] }],
  pay: [{ subject: 'position', change: 'changed', id: 'pos.staff', name: '员工', before: 100, after: 200, nowName: '员工', stay: [], leave: [] }],
};
const fine = { check: { status: 200, body: preview as unknown }, import: { status: 200, body: { ...demo, revision: demo.revision + 1 } as unknown } };
let answers = { ...fine };
setOrgAdapter(createHttpOrgAdapter((path: string) => {
  const { status, body } = path === '/api/org/check' ? answers.check : path === '/api/org/import' ? answers.import
    : { status: 200, body: path === '/api/org/presets' ? FIXTURE_ORG_PRESETS : demo };
  return Promise.resolve(new Response(JSON.stringify(body), { status }));
}, false));
const container = document.createElement('div');
document.body.appendChild(container);
const app = createRoot(container as unknown as Element);
const calm = async () => { for (let i = 0; i < 8; i++) await settle(); };
app.render(React.createElement(OrgSettingsTab));
await calm();
after(async () => { app.unmount(); await settle(); await vite.close(); });

const user = new User();
const find = (id: string): PageElement | undefined => document.documentElement.querySelectorAll(`[data-testid="${id}"]`)[0];
const at = (id: string): PageElement => { const el = find(id); assert.ok(el, id); return el; };
const items = (id: string) => at(id).querySelectorAll('li').map((li) => li.textContent);
async function choose() {
  const input = at('org-import-file') as PageElement & { files?: File[]; type?: string };
  input.type = 'file';
  input.files = [new File(['{}'], 'x.json')];
  input.dispatchEvent(new PageEvent('change'));
  await calm();
}
async function confirm() {
  await guard.click(at('org-import-confirm'));
  await calm();
}
afterEach(async () => {
  answers = { ...fine };
  if (find('org-import-cancel')) await user.mouse(at('org-import-cancel'));
  await calm();
});

test('a file with several faults: all of them are listed as the kernel says them, and that nothing was changed', async () => {
  const twin = '第 3 个职位「甲」和第 1 个职位重名了';
  const many = '一共有 33 个职位，最多 32 个职位，多出来的是第 33 个职位「职位32」';
  answers.check = refusal({ path: 'positions', message: many }, { path: 'positions[1].rank', message: '应在 1 到 9 之间' }, { path: 'positions[2].name', message: twin });
  await choose();
  assert.equal(find('org-import-dialog'), undefined);
  assert.deepEqual(items('org-transfer-problem'), [`${many}。`, '第 2 个职位的“职级”：应在 1 到 9 之间。', `${twin}。`]);
  assert.equal(at('org-transfer-problem').getAttribute('role'), 'alert');
  assert.equal(at('org-transfer-problem').querySelectorAll('svg').length, 1, 'a sign beside the words, not the colour alone');
  assert.match(at('org-transfer-problem').textContent, /^没有改动任何内容。这个文件不能导入，要改的都在下面：/);
  // One fault needs no list.
  answers.check = refusal({ path: 'positions[2].name', message: twin });
  await choose();
  assert.equal(at('org-transfer-problem').textContent, `这个文件不能导入。${twin}。没有改动任何内容。`);
  assert.deepEqual(items('org-transfer-problem'), []);
  // An older service names one fault and no list.
  answers.check = { status: 400, body: { error: '应在 1 到 9 之间', code: 'INVALID_ORG', path: 'positions[1].rank' } };
  await choose();
  assert.equal(at('org-transfer-problem').textContent, '这个文件不能导入。第 2 个职位的“职级”：应在 1 到 9 之间。没有改动任何内容。');
});

test('ids of the file that are taken for a member are named with whom they mean, in words beside a sign', async () => {
  await choose();
  assert.equal(find('org-import-renamed'), undefined, 'nothing to say when every id was the own one');
  await user.mouse(at('org-import-cancel'));
  await calm();
  answers.check = { status: 200, body: { ...preview, renamedMembers: [{ from: ' Codex', to: 'codex' }, { from: 'CLAUDE', to: 'claude' }] } };
  await choose();
  assert.match(at('org-import-renamed').textContent, /^文件里的成员编号「Codex」（[^）]+）、「CLAUDE」（[^）]+）写法和这里的不一样（大小写或空格），会按括号里的成员存。$/);
  assert.equal(at('org-import-renamed').querySelectorAll('svg').length, 1);
});

test('ticks that do not work out: the dialog stays and says whom to tick, every reason', async () => {
  const twin = '成员 ghost 的工资系数没勾，要留在现在的职位「乙」上，但文件里另有一个职位也叫「乙」，重名了。勾上 ghost 的工资系数，再导入';
  const many = '文件里有 32 个职位，没勾工资系数的成员还要留住 1 个：「乙」（ghost）。加起来 33 个，最多 32 个。至少让其中 1 个不用留：把括号里的成员都勾上，再导入';
  answers.import = refusal({ path: 'acceptPay', message: twin, members: [{ id: 'ghost-1', name: 'ghost' }] }, { path: 'acceptPay', message: many });
  await choose();
  await confirm();
  assert.deepEqual(items('org-import-problem'), [`${twin}。（ghost 就是「ghost-1」）`, `${many}。`]);
  assert.match(at('org-import-problem').textContent, /^没有导入。按现在的勾选不能导入，原因都在下面：/);
  assert.ok(find('org-import-pay-pos.staff'), 'the rows to tick are still there');
  answers.import = refusal({ path: 'acceptPay', message: twin });
  await confirm();
  assert.equal(at('org-import-problem').textContent, `没有导入。${twin}。`);
  assert.equal(find('org-save-bar'), undefined, 'nothing says it was imported');
});

test('an import that changed nothing says so, one that changed something says that', async () => {
  answers.import = { status: 200, body: demo };
  await choose();
  await confirm();
  assert.equal(find('org-import-dialog')?.querySelectorAll('[data-testid="org-import-confirm"]').length ?? 0, 0, 'closed');
  assert.equal(at('org-save-bar').textContent, ORG_TEXT.importedNothing);
  assert.match(ORG_TEXT.importedNothing, /^没有变化：.*什么都没有保存。$/);
  assert.doesNotMatch(ORG_TEXT.importedNothing, /已导入/);
  answers.import = fine.import;
  await choose();
  await confirm();
  assert.equal(at('org-save-bar').textContent, ORG_TEXT.imported);
});

test('a template that does not fit: the page says whom to tick, and offers it once they are', async () => {
  const small = FIXTURE_ORG_PRESETS.presets.find((p) => p.key === 'small')!;
  const name = small.document.positions[0].name;
  const like = demo.positions[0];
  const own = { ...like, id: 'pos_00000000000000aa', name, payMultiplierPct: 150, badgeShape: 5, isPreset: false };
  const positions = [...demo.positions.map((p) => (p.id === small.document.positions[0].id ? { ...p, name: '改过名' } : p)), own];
  const members = [{ ...demo.members[0], agentId: 'ghost', positionId: own.id }];
  useOrgStore.getState().receive({ ...demo, revision: demo.revision + 5, positions, members });
  await calm();
  await user.mouse(at('org-preset-small'));
  assert.equal(at('org-preset-problem').textContent,
    `成员 ghost 的工资系数没勾，要留在现在的职位「${name}」上，但模板里另有一个职位也叫「${name}」，重名了。勾上 ghost 的工资系数，再换。`);
  assert.ok(at('org-preset-yes').hasAttribute('disabled'));
  const [box] = at('org-preset-pay-ghost').querySelectorAll('input') as (PageElement & { checked?: boolean; type?: string })[];
  assert.ok(!box.checked);
  Object.assign(box, { type: 'checkbox', checked: true });
  box.dispatchEvent(new PageEvent('click'));
  await calm();
  assert.equal(find('org-preset-problem'), undefined);
  assert.ok(!at('org-preset-yes').hasAttribute('disabled'));
});

test('an import that did not switch the limits off never says that they are off', async () => {
  answers.import = { status: 200, body: { ...demo, revision: demo.revision + 100, enforced: true } };
  await choose();
  await confirm();
  assert.equal(at('org-save-bar').textContent, ORG_TEXT.importedStillOn);
  assert.match(ORG_TEXT.importedStillOn, /没有跟着关掉，现在仍然已生效/);
  assert.equal(at('org-enforcement').getAttribute('data-enforced'), 'true');
});
