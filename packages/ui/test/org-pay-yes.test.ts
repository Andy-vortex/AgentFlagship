// A saved position pays something else only after the user said yes to that row, from what is saved to what, whatever
// steps the draft went through (block OT1): random steps, held against a rule written out here on its own. The kernel's
// own guard is tested the same way in crates/kernel/src/org/routes_tests.rs, the page in org-preset-pay.test.ts.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import type { OrgPreset, OrgSnapshot, PutOrgRequest } from '@agent-office/shared';
import {
  addPosition, applyPreset, assignPosition, draftAfterSave, draftOf, overLatest, patchDuties, patchGrants, patchPosition, payChangesOf, payClashes, presetFits, presetPay,
  problemsOf, removePosition, requestOf, typePay, type OrgDraft,
} from '../src/components/org/orgDraft.ts';
import { payKey, payMoved, readPct } from '../src/components/org/orgPay.ts';
import { createHttpOrgAdapter } from '../src/org/api.ts';
import { createFakeOrg } from '../src/org/fakeServer.ts';
import { FIXTURE_ORG_DEMO, FIXTURE_ORG_PRESETS } from '../src/org/fixture.ts';

const demo = FIXTURE_ORG_DEMO as OrgSnapshot;
let seed = 0;
const below = (n: number) => { seed = (seed * 1664525 + 1013904223) >>> 0; return Math.floor((seed / 2 ** 32) * n); };
const pick = <T>(list: readonly T[]): T => list[below(list.length)];
const PCT = [50, 80, 100, 100, 150, 200, 300];

function company(): OrgSnapshot {
  const own = ['顾问', '助理'].slice(0, below(3)).map((name, i) => ({ ...demo.positions[4], id: `pos_00000000000000a${i}`, name, sortOrder: 20 + i }));
  const positions = [...demo.positions.filter((_, i) => i === 0 || below(5) > 0), ...own].map((p) => ({ ...p, payMultiplierPct: pick(PCT) }));
  return { ...demo, positions, members: demo.members.map((m) => ({ ...m, positionId: pick([...positions.map((p) => p.id), null]) })) };
}

/** Any of the three templates, as it is or with other numbers. */
function template(): OrgPreset {
  const preset = structuredClone(pick(FIXTURE_ORG_PRESETS.presets));
  if (below(2)) for (const p of preset.document.positions) p.payMultiplierPct = pick(PCT);
  return preset;
}

/** The saved position that `p` of the request is, as the kernel sees it: of its id, else of its name when that one's id is gone. */
const same = (org: OrgSnapshot, sent: Pick<PutOrgRequest, 'positions'>, p: { id: string; name: string }) =>
  org.positions.find((x) => x.id === p.id) ?? org.positions.find((x) => x.name === p.name && !sent.positions.some((n) => n.id === x.id));

let made = 0;
/** One step that says yes to no multiplier. */
function step(draft: OrgDraft, org: OrgSnapshot): OrgDraft {
  const { id } = pick(draft.positions);
  const names = [...org.positions.map((p) => p.name), '新名字', '总监'].filter((name) => !draft.positions.some((p) => p.name === name));
  switch (below(8)) {
    case 0: case 1: return applyPreset(draft, template());
    case 2: return removePosition(draft, id);
    case 3: case 4: {
      const added = `pos_${(++made).toString(16).padStart(16, 'f')}`;
      const next = addPosition(draft, added);
      return names.length ? patchPosition(next, added, { name: pick(names) }) : next;
    }
    case 5: return names.length ? patchPosition(draft, id, { name: pick(names) }) : draft;
    case 6: return patchGrants(patchDuties(draft, id, { summary: '别的' }), id, { canReview: below(2) === 0 });
    default: return assignPosition(draft, pick(draft.members).agentId, id);
  }
}

/** Only a draft the page would send: problems are shown, and saving is off. */
const sendable = (draft: OrgDraft) => presetFits(draft) && !problemsOf(draft).length;

test('no yes: after any three steps every saved position pays what is saved', () => {
  seed = 20261225;
  let [sent, anew, back] = [0, 0, 0];
  for (let round = 0; round < 6000; round++) {
    const org = company();
    let draft = draftOf(org);
    for (let n = below(3); n >= 0; n--) {
      draft = step(draft, org);
      if (!sendable(draft)) continue;
      sent += 1;
      const body = requestOf(draft, false);
      assert.equal(body.payChanges, undefined, `round ${round}`);
      for (const p of body.positions) {
        const was = same(org, body, p);
        if (!was) continue;
        assert.equal(p.payMultiplierPct, was.payMultiplierPct, `round ${round}: ${p.name}`);
        assert.equal(draft.positions.find((x) => x.id === p.id)!.payMultiplierPct, p.payMultiplierPct, `round ${round}: ${p.name} is shown as it is sent`);
        if (was.id !== p.id) anew += 1;
        if (was.payMultiplierPct !== 100) back += 1;
      }
    }
  }
  assert.ok(sent > 5000 && anew > 300 && back > 5000, JSON.stringify({ sent, anew, back }));
});

test('some ticked, some typed: exactly those rows change, and the request says from what to what', () => {
  seed = 20261226;
  let [ticked, typed, kept] = [0, 0, 0];
  for (let round = 0; round < 6000; round++) {
    const org = company();
    let draft = draftOf(org);
    for (let n = below(3); n > 0; n--) draft = step(draft, org);
    if (!sendable(draft)) continue;
    const wanted = new Map<string, number>();
    if (below(2)) {
      const preset = template();
      const yes = new Set(presetPay(draft, preset).filter(() => below(2)).map(payKey));
      draft = applyPreset(draft, preset, yes);
      for (const p of preset.document.positions) if (yes.has(`position:${p.id}`)) wanted.set(p.id, p.payMultiplierPct);
    }
    if (below(2)) {
      const { id } = pick(draft.positions), pct = pick(PCT);
      draft = typePay(draft, id, ` ${pct} `);
      wanted.set(id, pct);
      typed += 1;
    }
    if (below(2)) draft = patchDuties(draft, pick(draft.positions).id, { summary: '别的' });
    if (!sendable(draft)) continue;
    const body = requestOf(draft, false);
    const changes: unknown[] = [];
    for (const p of body.positions) {
      const was = same(org, body, p);
      if (!was) continue;
      const to = wanted.get(p.id) ?? was.payMultiplierPct;
      assert.equal(p.payMultiplierPct, to, `round ${round}: ${p.name}`);
      if (to === was.payMultiplierPct) { kept += 1; continue; }
      changes.push({ positionId: p.id, from: was.payMultiplierPct, to });
      ticked += 1;
    }
    assert.deepEqual(body.payChanges ?? [], changes, `round ${round}`);
  }
  assert.ok(ticked > 500 && typed > 500 && kept > 5000, JSON.stringify({ ticked, typed, kept }));
});

test('a difference nobody said yes to is never told to the kernel as agreed', () => {
  seed = 20261228;
  let [differ, agreed] = [0, 0];
  for (let round = 0; round < 2000; round++) {
    const org = company();
    const yes = pick(org.positions).id, to = pick(PCT);
    const clean = below(2) ? typePay(draftOf(org), yes, String(to)) : draftOf(org);
    // Multipliers in the draft that went past every yes, as a mistake elsewhere in the page would leave them.
    const draft: OrgDraft = { ...clean, positions: clean.positions.map((p) => ({ ...p, payMultiplierPct: below(2) ? pick(PCT) : p.payMultiplierPct })) };
    const from = org.positions.find((p) => p.id === yes)!.payMultiplierPct;
    const rows = clean.yes[yes] && from !== to ? [{ positionId: yes, from, to }] : [];
    assert.deepEqual(payChangesOf(draft), rows, `round ${round}`);
    const body = requestOf(draft, false);
    assert.deepEqual(body.payChanges ?? [], rows, `round ${round}`);
    for (const p of body.positions) assert.equal(p.payMultiplierPct, p.id === yes && rows.length ? to : org.positions.find((x) => x.id === p.id)!.payMultiplierPct, `round ${round}`);
    differ += draft.positions.filter((p, i) => p.payMultiplierPct !== org.positions[i].payMultiplierPct && p.id !== yes).length;
    agreed += rows.length;
  }
  assert.ok(differ > 1000 && agreed > 500, JSON.stringify({ differ, agreed }));
});

test('who is moved by hand to another multiplier is told, from what is saved, and nobody else', () => {
  const org: OrgSnapshot = {
    ...demo, positions: demo.positions.map((p) => ({ ...p, payMultiplierPct: p.id === 'pos.director' ? 150 : p.id === 'pos.gm' ? 50 : 100 })),
    members: ['a', 'b', 'c'].map((agentId) => ({ ...demo.members[0], agentId, positionId: agentId === 'c' ? 'pos.staff' : 'pos.director', departmentId: null, reportsTo: null })),
  };
  const told = (draft: OrgDraft) => payMoved(org, draft).map((r) => [r.id, r.before, r.after]);
  const start = draftOf(org), NEW = 'pos_00000000000000cc';
  assert.deepEqual(told(start), []);
  const gone = removePosition(start, 'pos.director');
  assert.deepEqual(told(gone), [['a', 150, 100], ['b', 150, 100]]);
  const named = (name: string) => assignPosition(patchPosition(addPosition(gone, NEW), NEW, { name }), 'a', NEW);
  assert.deepEqual(told(named('总监2')), [['a', 150, 100], ['b', 150, 100]], 'another name: another position, at the usual multiplier');
  assert.deepEqual(told(named('总监')), [['b', 150, 100]], 'the same name: the same position');
  assert.deepEqual(told(assignPosition(start, 'a', 'pos.gm')), [['a', 150, 50]]);
  assert.deepEqual(told(assignPosition(start, 'c', 'pos.manager')), [], 'the same multiplier there');
  assert.deepEqual(told(assignPosition(start, 'c', 'pos.director')), [['c', 100, 150]]);
  assert.deepEqual(told(assignPosition(typePay(start, 'pos.director', '100'), 'c', 'pos.director')), [], 'typed there to what it was');
  assert.deepEqual(told(assignPosition(assignPosition(start, 'a', null), 'a', 'pos.director')), [], 'and back');
  assert.deepEqual(told(assignPosition(typePay(start, 'pos.gm', 'x'), 'a', 'pos.gm')), [], 'no number yet');
});

test('a yes is for one saved position: deleted, renamed or made anew, it goes to no other', () => {
  const org: OrgSnapshot = { ...demo, positions: demo.positions.map((p) => ({ ...p, payMultiplierPct: 150 })) };
  const of = (draft: OrgDraft, id: string) => draft.positions.find((p) => p.id === id)!.payMultiplierPct;
  const NEW = 'pos_00000000000000cc';
  let draft = typePay(draftOf(org), 'pos.director', '120');
  draft = patchPosition(addPosition(removePosition(draft, 'pos.director'), NEW), NEW, { name: '总监' });
  assert.equal(of(draft, NEW), 150, 'made anew: the yes was for the one that was deleted');
  draft = typePay(draft, NEW, '130');
  assert.deepEqual(requestOf(draft, false).payChanges, [{ positionId: NEW, from: 150, to: 130 }]);
  draft = patchPosition(removePosition(draft, 'pos.manager'), NEW, { name: '部门经理' });
  assert.equal(of(draft, NEW), 150, 'it is another saved one now, which happens to pay the same');
  assert.equal(of(patchPosition(draft, NEW, { name: '总监' }), NEW), 130, 'and the first again');
  // On the way through a name that was deleted, a new position gets no multiplier it keeps.
  let fresh = addPosition(removePosition(draftOf(org), 'pos.director'), NEW);
  for (const [name, pct] of [['总', 100], ['总监', 150], ['总监助理', 100]] as const) {
    fresh = patchPosition(fresh, NEW, { name });
    assert.equal(of(fresh, NEW), pct, name);
  }
});

test('typed while a save is on its way: on top of what was saved', async () => {
  const http = createHttpOrgAdapter(createFakeOrg({ mode: 'demo' }).fetch, true);
  const first = draftOf(demo), before = first.positions.find((p) => p.id === 'pos.director')!.payMultiplierPct;
  const sent = typePay(first, 'pos.director', '120');
  const saved = await http.putOrg(requestOf(sent, false));
  assert.ok(saved.ok, JSON.stringify(saved));
  for (const [now, pct, changes] of [
    [typePay(sent, 'pos.director', '130'), 130, [{ positionId: 'pos.director', from: 120, to: 130 }]],
    [typePay(sent, 'pos.director', String(before)), before, [{ positionId: 'pos.director', from: 120, to: before }]],
    [patchPosition(sent, 'pos.director', { name: '主任' }), 120, undefined],
  ] as const) {
    const body = requestOf(draftAfterSave({ ok: true, org: saved.value }, sent, now)!, false);
    assert.equal(body.positions.find((p) => p.id === 'pos.director')!.payMultiplierPct, pct);
    assert.deepEqual(body.payChanges, changes);
  }
});

test('after a change elsewhere every multiplier that differs is a row, and only the ticked ones are mine', () => {
  seed = 20261227;
  let [rows, over] = [0, 0];
  for (let round = 0; round < 4000; round++) {
    const org = company();
    let draft = draftOf(org);
    for (let n = below(3); n >= 0; n--) draft = step(draft, org);
    if (below(2)) draft = typePay(draft, pick(draft.positions).id, String(pick(PCT)));
    const now: OrgSnapshot = { ...org, revision: org.revision + 1, positions: org.positions.map((p) => (below(2) ? { ...p, payMultiplierPct: pick(PCT) } : p)) };
    if (!sendable(draft)) continue;
    const mine = requestOf(draft, false);
    const clashes = payClashes(draft, now);
    const ticked = new Set(clashes.filter(() => below(2)).map(payKey));
    const body = requestOf(overLatest(draft, now, ticked), false);
    assert.equal(body.revision, now.revision);
    for (const p of body.positions) {
      const [stored, own] = [same(now, body, p)?.payMultiplierPct, mine.positions.find((x) => x.id === p.id)!.payMultiplierPct];
      const agreed = mine.payChanges?.some((c) => c.positionId === p.id && c.from === stored);
      const row = clashes.find((r) => r.id === p.id);
      assert.equal(!!row, stored !== undefined && stored !== own && !agreed, `round ${round}: ${p.name}`);
      assert.equal(p.payMultiplierPct, stored === undefined || agreed || ticked.has(`position:${p.id}`) ? own : stored, `round ${round}: ${p.name}`);
      const said = body.payChanges?.find((c) => c.positionId === p.id);
      assert.deepEqual(said, stored === undefined || stored === p.payMultiplierPct ? undefined : { positionId: p.id, from: stored, to: p.payMultiplierPct });
      if (row) { rows += 1; if (ticked.has(payKey(row))) over += 1; }
    }
  }
  assert.ok(rows > 1000 && over > 300, JSON.stringify({ rows, over }));
});

test('what is typed is read as it stands or not at all', () => {
  for (const [text, pct] of [['120', 120], [' 120 ', 120], ['\u3000120', 120], ['1000', 1000]] as const) assert.equal(readPct(text), pct, text);
  for (const text of ['', ' ', '10.5', '100.0', '-60', '+60', '1 20', '1,000', '１２０', '120%', '0x64', '1e2', '0120', '一百']) assert.ok(Number.isNaN(readPct(text)), text);
});
