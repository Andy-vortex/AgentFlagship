// The organization chart (block R13): components/org/orgTree.ts and its wording.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { ORG_DEPARTMENT_ID_PATTERN, ORG_LIMITS, ORG_USER_NODE } from '@agent-office/shared/org';
import { draftOf, isDirty, type OrgDraft } from '../src/components/org/orgDraft.ts';
import { orgText } from '../src/components/org/orgText.ts';
import {
  CARD, addDepartment, cardAt, departmentProblem, dropHint, layoutTree, moveRefusal, newDepartmentId, removeDepartment, setDepartment, setSuperior, subordinatesOf, treeOf,
  type OrgTreeNode,
} from '../src/components/org/orgTree.ts';
import { FIXTURE_ORG_DEMO } from '../src/org/fixture.ts';

const demo = draftOf(FIXTURE_ORG_DEMO);
const people = ['claude', 'codex', 'gemini', 'opencode', 'aider', 'kimi'];

function chain(pairs: Record<string, string | null>): OrgDraft {
  return Object.entries(pairs).reduce((d, [agentId, reportsTo]) => ({
    ...d, members: [...d.members, { agentId, positionId: null, departmentId: null, reportsTo, personalDuty: '', limits: {} }],
  }), { ...demo, members: [] } as OrgDraft);
}

test('chart: a drop target says in words and by its line, not only by colour, whether the card may land', () => {
  assert.deepEqual(dropHint(demo, 'codex', 'opencode'), { ok: true, text: '放到这里' });
  assert.deepEqual(dropHint(demo, 'codex', ORG_USER_NODE), { ok: true, text: '放到这里' });
  assert.deepEqual(dropHint(demo, 'claude', 'gemini'), { ok: false, text: '不能放：会绕成一圈' });
  const chart = readFileSync(new URL('../src/components/org/OrgChart.tsx', import.meta.url), 'utf8');
  assert.match(chart, /ok \? 'border-2 border-solid [^']*' : 'border-2 border-dashed [^']*'/);
  assert.equal(chart.match(/<DropLabel /g)?.length, 2);
});

test('chart: everyone under the user in display order, people without a superior wait outside', () => {
  const tree = treeOf(demo, people);
  assert.deepEqual(tree.roots, [{ id: 'claude', children: [
    { id: 'codex', children: [{ id: 'gemini', children: [] }] },
    { id: 'opencode', children: [{ id: 'aider', children: [] }] },
  ] }]);
  assert.deepEqual(tree.loose, ['kimi']);
});

test('chart: a circle or a missing superior in the data ends, and nobody is lost or drawn twice', () => {
  const draft = chain({ a: 'b', b: 'a', c: 'gone', d: ORG_USER_NODE, e: 'd' });
  const tree = treeOf(draft, ['a', 'b', 'c', 'd', 'e']);
  assert.deepEqual(tree, { roots: [{ id: 'd', children: [{ id: 'e', children: [] }] }], loose: ['a', 'b', 'c'] });
  assert.deepEqual([...subordinatesOf(draft, 'a')], ['b']);
});

test('chart: moving takes the whole branch; oneself and anyone below are refused', () => {
  assert.equal(moveRefusal(demo, 'claude', 'claude'), 'self');
  assert.equal(moveRefusal(demo, 'claude', 'codex'), 'circle');
  assert.equal(moveRefusal(demo, 'claude', 'gemini'), 'circle', 'however deep');
  assert.equal(moveRefusal(demo, 'codex', 'opencode'), null);
  assert.equal(moveRefusal(demo, 'codex', ORG_USER_NODE), null);
  assert.equal(setSuperior(demo, 'claude', 'gemini'), demo);
  const moved = treeOf(setSuperior(demo, 'codex', 'opencode'), people);
  assert.deepEqual(moved.roots[0].children.map((c) => c.id), ['opencode']);
  assert.deepEqual(moved.roots[0].children[0].children.map((c) => [c.id, c.children.length]), [['codex', 1], ['aider', 0]]);
});

test('chart: a move is a change to save, for someone without a row too; putting it back is none', () => {
  const once = setSuperior(demo, 'kimi', 'codex');
  assert.equal(isDirty(once, FIXTURE_ORG_DEMO), true);
  assert.equal(isDirty(setSuperior(once, 'kimi', null), FIXTURE_ORG_DEMO), false);
  assert.equal(setSuperior(demo, 'codex', 'claude'), demo, 'already there');
});

test('chart: departments: names checked, ids by the contract, deleting one leaves its people without', () => {
  const id = newDepartmentId();
  assert.match(id, ORG_DEPARTMENT_ID_PATTERN);
  const draft = setDepartment(addDepartment(demo, id, ' 测试部 '), 'kimi', id);
  assert.equal(draft.departments.at(-1)!.name, '测试部');
  assert.equal(draft.departments.at(-1)!.sortOrder, 2);
  for (const bad of ['', '  ', '测试部', '部'.repeat(ORG_LIMITS.departmentName.max + 1), 'a\nb']) assert.ok(departmentProblem(draft, bad), JSON.stringify(bad));
  assert.equal(addDepartment(draft, newDepartmentId(), '测试部'), draft);
  const without = removeDepartment(draft, id);
  assert.equal(without.members.find((m) => m.agentId === 'kimi')!.departmentId, null);
  assert.equal(without.members.find((m) => m.agentId === 'codex')!.departmentId, 'dept_0000000000000001');
});

test('chart: cards never overlap, stay inside, one line to each, and a point finds its card', () => {
  const leaf = (id: string): OrgTreeNode => ({ id, children: [] });
  const shapes: OrgTreeNode[][] = [
    [], [leaf('a')], [leaf('a'), leaf('b'), leaf('c')],
    treeOf(demo, people).roots,
    [{ id: 'a', children: [leaf('b'), { id: 'c', children: [leaf('d'), leaf('e'), leaf('f')] }] }, { id: 'g', children: [{ id: 'h', children: [leaf('i')] }] }, leaf('j')],
  ];
  for (const roots of shapes) {
    const l = layoutTree(roots);
    assert.equal(l.cards[0].id, ORG_USER_NODE);
    assert.equal(l.lines.length, l.cards.length - 1);
    for (const [i, a] of l.cards.entries()) {
      assert.ok(a.x >= 0 && a.y >= 0 && a.x + CARD.width <= l.width && a.y + CARD.height <= l.height, `${a.id} inside`);
      assert.equal(cardAt(l, a.x + CARD.width / 2, a.y + CARD.height / 2), a.id);
      for (const b of l.cards.slice(i + 1)) {
        assert.ok(a.x + CARD.width <= b.x || b.x + CARD.width <= a.x || a.y + CARD.height <= b.y || b.y + CARD.height <= a.y, `${a.id} and ${b.id}`);
      }
    }
    assert.equal(cardAt(l, l.width + 1, 0), null);
  }
  // Doers under one head go down, not sideways.
  const doers = layoutTree([{ id: 'x', children: ['a', 'b', 'c', 'd', 'e', 'f'].map(leaf) }]);
  assert.ok(doers.width < CARD.width * 2);
});

test('chart: the wording says what a line means and what it does not', () => {
  for (const on of [false, true]) assert.match(orgText(on).chartNote, /不会替你审批.*不会自己往下拆活/);
  assert.match(orgText(false).chartNote, /不影响派工/);
  assert.match(orgText(true).chartNote, /只有下面那条.*会用到它/);
  const chart = readFileSync(new URL('../src/components/org/OrgChart.tsx', import.meta.url), 'utf8');
  assert.match(chart, /\{orgText\(enforced\)\.chartNote\}/);
  assert.match(chart, /只有你能点头/);
  assert.match(chart, /title=\{ORG_TEXT\.onlyYou\}/);
});
