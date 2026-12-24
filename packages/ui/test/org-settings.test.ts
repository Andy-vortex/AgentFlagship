// The organization page's draft and wording (block R12): components/org/{orgDraft,orgText}.ts.
import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import test from 'node:test';
import { ORG_GRANT_INFO, ORG_LIMITS, ORG_NEW_POSITION_GRANTS, ORG_POSITION_ID_PATTERN, ORG_TASK_ROLES } from '@agent-office/shared/org';
import {
  addPosition, applyPreset, assignPosition, canAddPosition, canEnforce, draftAfterSave, draftOf, findingsToAcknowledge, holdersOf, isDirty, limitsChanged,
  movePosition, newPositionId, patchDuties, patchGrants, patchPosition, placeOf, presetLosses, problemsOf, removePosition, requestOf, restrictionCount,
  scopeProblem, toggleRole,
} from '../src/components/org/orgDraft.ts';
import { GRANT_TEXT, ORG_TEXT, ROLE_TEXT, presetWarning } from '../src/components/org/orgText.ts';
import { createHttpOrgAdapter, createUnservedOrgAdapter, setOrgAdapter } from '../src/org/api.ts';
import { FAKE_REFUSAL, createFakeOrg } from '../src/org/fakeServer.ts';
import { useOrgStore } from '../src/org/store.ts';
import { FIXTURE_ORG_DEMO, FIXTURE_ORG_PRESETS, createFixtureOrgSnapshot } from '../src/org/fixture.ts';

const demo = FIXTURE_ORG_DEMO;

test('draft: untouched is clean, spaces at the ends are no change, and the saved data is never touched', () => {
  const before = JSON.stringify(demo);
  const draft = draftOf(demo);
  assert.equal(isDirty(draft, demo), false);
  assert.equal(isDirty(patchPosition(draft, 'pos.gm', { name: ' 总经理 ' }), demo), false);
  assert.equal(isDirty(patchPosition(draft, 'pos.gm', { name: '厂长' }), demo), true);
  draft.positions[0].grants.roles.push('design');
  assert.equal(JSON.stringify(demo), before);
});

test('draft: an ordinary save carries the revision and the enforcement it was given, cleaned text and the order', () => {
  let draft = movePosition(draftOf(demo), 'pos.gm', -1);
  draft = patchDuties(draft, 'pos.gm', { items: ['  看总账 ', '   '] });
  draft = patchGrants(draft, 'pos.gm', { writeScope: ['src/ ', ''] });
  const request = requestOf(draft, false);
  assert.equal(request.revision, demo.revision);
  assert.equal(request.enforced, false);
  assert.equal('acknowledge' in request, false);
  assert.deepEqual(request.positions.slice(0, 2).map((p) => [p.id, p.sortOrder]), [['pos.gm', 0], ['pos.chairman', 1]]);
  assert.deepEqual(request.positions[0].duties.items, ['看总账']);
  assert.deepEqual(request.positions[0].grants.writeScope, ['src/']);
  assert.deepEqual(requestOf(draft, true, ['NO_REVIEWER_PATH']).acknowledge, ['NO_REVIEWER_PATH']);
  assert.equal(movePosition(draft, 'pos.gm', -1), draft, 'the first cannot go up');
});

test('draft: a new position starts as staff, with its own id and name; the limit holds', () => {
  const id = newPositionId();
  assert.match(id, ORG_POSITION_ID_PATTERN);
  let draft = addPosition(draftOf(demo), id);
  assert.deepEqual(draft.positions.at(-1)!.grants, ORG_NEW_POSITION_GRANTS);
  draft = addPosition(draft, newPositionId());
  assert.deepEqual(draft.positions.slice(-2).map((p) => p.name), ['新职位', '新职位 2']);
  assert.deepEqual(problemsOf(draft), []);
  while (canAddPosition(draft)) draft = addPosition(draft, newPositionId());
  assert.equal(draft.positions.length, ORG_LIMITS.positions.max);
  assert.equal(addPosition(draft, newPositionId()), draft);
});

test('draft: deleting a position leaves its holders without one, and the last position stays', () => {
  let draft = draftOf(demo);
  assert.deepEqual(holdersOf(draft, 'pos.manager'), ['codex', 'opencode']);
  draft = removePosition(draft, 'pos.manager');
  assert.equal(draft.members.find((m) => m.agentId === 'codex')!.positionId, null);
  assert.equal(draft.members.length, demo.members.length);
  for (const p of [...draft.positions]) draft = removePosition(draft, p.id);
  assert.equal(draft.positions.length, 1);
});

test('draft: a template replaces positions and rules; people keep a position only if it still exists', () => {
  const small = FIXTURE_ORG_PRESETS.presets.find((p) => p.key === 'small')!;
  const draft = applyPreset(draftOf(demo), small);
  assert.deepEqual(draft.positions.map((p) => p.id), ['pos.chairman', 'pos.gm', 'pos.staff']);
  const held = Object.fromEntries(draft.members.map((m) => [m.agentId, m.positionId]));
  assert.deepEqual([held.claude, held.codex, held.gemini], ['pos.gm', null, 'pos.staff']);
  assert.ok(draft.members.every((m) => m.departmentId === null));
  draft.positions[0].name = 'x';
  assert.notEqual(small.document.positions[0].name, 'x', 'the template itself is copied');
});

test('draft: the question about enforcing follows changes of limits, not of words', () => {
  const draft = draftOf(demo);
  assert.equal(limitsChanged(patchDuties(draft, 'pos.gm', { summary: '换个说法' }), demo), false);
  assert.equal(limitsChanged(patchPosition(draft, 'pos.gm', { name: '厂长', badge: 'red' }), demo), false);
  assert.equal(limitsChanged(patchGrants(draft, 'pos.gm', { canReview: false }), demo), true);
  assert.equal(limitsChanged(assignPosition(draft, 'claude', null), demo), true);
  assert.equal(limitsChanged({ ...draft, rules: { ...draft.rules, reviewerOutranks: true } }, demo), true);
});

test('draft: assigning someone new adds a row, and an empty row is not sent', () => {
  const fresh = createFixtureOrgSnapshot();
  const draft = assignPosition(draftOf(fresh), 'claude', 'pos.gm');
  assert.deepEqual(requestOf(draft, false).members.map((m) => [m.agentId, m.positionId]), [['claude', 'pos.gm']]);
  assert.equal(isDirty(assignPosition(draft, 'claude', null), fresh), false);
});

test('draft: what the service would refuse is named by field', () => {
  const with_ = (patch: Parameters<typeof patchPosition>[2]) => problemsOf(patchPosition(draftOf(demo), 'pos.gm', patch)).map((p) => p.field);
  assert.deepEqual(problemsOf(draftOf(demo)), []);
  assert.deepEqual(with_({ name: ' ' }), ['name']);
  assert.deepEqual(with_({ name: '一二三四五六七八九十一二三' }), ['name']);
  assert.deepEqual(problemsOf(patchPosition(draftOf(demo), 'pos.gm', { name: '员工' })).map((p) => [p.positionId, p.field]), [['pos.gm', 'name'], ['pos.staff', 'name']]);
  const gm = draftOf(demo).positions.find((p) => p.id === 'pos.gm')!;
  assert.deepEqual(with_({ duties: { ...gm.duties, summary: '两\n行', items: ['好', 'x'.repeat(61)] } }), ['summary', 'items.1']);
  assert.deepEqual(with_({ grants: { ...gm.grants, writeScope: ['src/', '../x/'], timeLimitSecs: 29, maxTasksPerRun: 13, maxAttempts: 7 } }),
    ['writeScope', 'timeLimitSecs', 'maxTasksPerRun', 'maxAttempts']);
  for (const bad of ['/src/', 'C:/x/', 'src', 'a\\b/', 'a/../b/']) assert.ok(scopeProblem(bad), bad);
  assert.equal(scopeProblem('packages/ui/src/'), null);
});

test('draft: a folder the kernel refuses is refused here (is_write_scope in crates/kernel/src/org/model.rs)', () => {
  for (const bad of ['src//ui/', './src/', 'src/./ui/', 'src/ ui/', 'src/ui /', 'src/a:b/', '//', 'src/../x/']) assert.ok(scopeProblem(bad), bad);
  for (const good of ['src/', ' src/ui/ ', '.github/', 'my docs/a.b/', '文档/']) assert.equal(scopeProblem(good), null, good);
});

test('draft: the kernel\'s path finds the input it is about, or none', () => {
  let draft = draftOf(demo);
  const [, second] = draft.positions;
  draft = patchDuties(draft, second.id, { items: ['', '写周报', ' ', '看总账'] });
  const place = (path: string) => placeOf(draft, path);
  assert.deepEqual(place('positions[1].grants.writeScope[0]'), { positionId: second.id, field: 'writeScope' });
  assert.deepEqual(place('positions[0].name'), { positionId: draft.positions[0].id, field: 'name' });
  assert.deepEqual(place('positions[1].duties.summary'), { positionId: second.id, field: 'summary' });
  assert.deepEqual(place('positions[1].grants.maxAttempts'), { positionId: second.id, field: 'maxAttempts' });
  assert.deepEqual(place('positions[1].duties.items[1]'), { positionId: second.id, field: 'items.3' }, 'blank lines were not sent');
  for (const none of ['positions', 'positions[99].name', 'positions[1].duties.items[2]', 'positions[1].duties.tags[0]', 'members[0].reportsTo', 'departments[0].name', '']) {
    assert.equal(place(none), null, none);
  }
});

test('draft: a refused save keeps the draft, a good one keeps only what was typed meanwhile', async () => {
  const store = () => useOrgStore.getState();
  const http = (status: number, body: unknown) => createHttpOrgAdapter(() => Promise.resolve(new Response(JSON.stringify(body), { status })), true);
  const mine = patchPosition(draftOf(demo), 'pos.gm', { name: '厂长' });
  for (const [adapter, reason, path] of [
    [http(500, { error: 'boom' }), 'failed', undefined],
    [createHttpOrgAdapter(() => Promise.reject(new TypeError('Failed to fetch')), true), 'failed', undefined],
    [createHttpOrgAdapter(createFakeOrg({ mode: 'demo', refusing: true }).fetch, true), 'failed', FAKE_REFUSAL.path],
    [http(409, { error: 'x', code: 'REVISION_CONFLICT' }), 'conflict', undefined],
    [http(409, { error: 'x', code: 'ORG_NOT_READY', diagnostics: [] }), 'notReady', undefined],
    [createUnservedOrgAdapter(), 'unavailable', undefined],
  ] as const) {
    store().reset();
    setOrgAdapter(adapter);
    const outcome = await store().save(requestOf(mine, false));
    assert.equal(!outcome.ok && outcome.reason, reason);
    assert.equal(!outcome.ok && outcome.reason === 'failed' ? outcome.path : undefined, path);
    assert.equal(draftAfterSave(outcome, mine, mine), mine, `${reason}: what was typed stays`);
  }
  store().reset();
  setOrgAdapter(createHttpOrgAdapter(createFakeOrg({ mode: 'demo' }).fetch, true));
  const saved = await store().save(requestOf(mine, false));
  assert.ok(saved.ok);
  assert.equal(draftAfterSave(saved, mine, mine), null);
  const later = patchPosition(mine, 'pos.gm', { name: '厂长二' });
  assert.deepEqual(draftAfterSave(saved, mine, later), { ...later, revision: saved.org.revision });
  // Saving on the page touches the draft in one place only: through draftAfterSave (JSX does not load under node, so read it).
  const tab = readFileSync(new URL('../src/components/org/OrgSettingsTab.tsx', import.meta.url), 'utf8');
  const onSave = tab.slice(tab.indexOf('const onSave ='), tab.indexOf('const onTurn ='));
  assert.deepEqual(onSave.match(/(?:setDraft|useDraftStore\.setState|edit)\(.*/g), ['setDraft(draftAfterSave(outcome, draft, useDraftStore.getState().draft));']);
  setOrgAdapter(null);
  store().reset();
});

test('draft: a template names who loses the position and how many departments go, before it is taken', () => {
  const preset = (key: string) => FIXTURE_ORG_PRESETS.presets.find((p) => p.key === key)!;
  assert.deepEqual(presetLosses(draftOf(demo), preset('small')), { members: ['codex', 'opencode'], departments: demo.departments.length });
  assert.deepEqual(presetLosses(draftOf(createFixtureOrgSnapshot()), preset('small')), { members: [], departments: 0 });
  assert.equal(presetWarning('小团队', ['Codex CLI', 'OpenCode'], 2, false), '换成「小团队」后，Codex CLI、OpenCode 会变成没有职位，2 个部门会去掉。');
  assert.match(presetWarning('小团队', ['Codex CLI'], 0, true), /^换成「小团队」后，Codex CLI 会变成没有职位。没有职位的成员不受限制。$/);
  assert.doesNotMatch(presetWarning('小团队', [], 1, true), /不受限制/);
});

test('draft: roles keep the contract order; the list counts what is limited', () => {
  assert.deepEqual(toggleRole(['implement', 'docs'], 'design'), ['design', 'implement', 'docs']);
  assert.deepEqual(toggleRole([...ORG_TASK_ROLES], 'verify'), ['design', 'implement', 'docs']);
  const count = (id: string) => restrictionCount(demo.positions.find((p) => p.id === id)!.grants);
  assert.equal(count('pos.chairman'), 0);
  assert.equal(count('pos.staff'), 4); // no supervising, no reviewing, two roles, four attempts
});

test('enforcing: every serious finding needs its own tick, warnings do not', () => {
  const findings = [
    { code: 'NO_REVIEWER_PATH', severity: 'error', message: 'a' }, { code: 'NO_REVIEWER_PATH', severity: 'error', message: 'b' },
    { code: 'NO_SUPERVISOR_ELIGIBLE', severity: 'error', message: 'c' }, { code: 'SUBTREE_EMPTY', severity: 'warn', message: 'd' },
  ] as const;
  assert.deepEqual(findingsToAcknowledge(findings).map((d) => d.code), ['NO_REVIEWER_PATH', 'NO_SUPERVISOR_ELIGIBLE']);
  assert.equal(canEnforce(findings, new Set()), false);
  assert.equal(canEnforce(findings, new Set(['NO_REVIEWER_PATH'])), false);
  assert.equal(canEnforce(findings, new Set(['NO_REVIEWER_PATH', 'NO_SUPERVISOR_ELIGIBLE'])), true);
  assert.equal(canEnforce([findings[3]], new Set()), true);
});

test('wording: honest about what is not in effect, who approves and who splits work', () => {
  assert.match(ORG_TEXT.inactive, /未生效/);
  assert.match(ORG_TEXT.inactiveBody, /不会拦住任何事.*派工和复核都和没有职位时一样.*只有小世界里的工资会按职位的工资系数算/);
  assert.match(ORG_TEXT.unavailableBody, /不能新建或保存/);
  assert.match(ORG_TEXT.onlyYou, /任何职位都不能替你点头.*批准方案.*授权命令和插件.*合并.*花钱.*写回你的文件夹.*董事长/);
  assert.match(ORG_TEXT.oneLeader, /只有主控一位.*部门经理.*不会自己再往下拆活/);
  assert.match(ORG_TEXT.softTitle, /仅作为提示/);
  for (const { key } of ORG_GRANT_INFO) assert.ok(GRANT_TEXT[key].label, key);
  assert.deepEqual(Object.keys(ROLE_TEXT), [...ORG_TASK_ROLES]);
  // Nothing on the page offers a position the user's own decisions.
  const labels = Object.values(GRANT_TEXT).map((g) => g.label).join('|');
  assert.doesNotMatch(labels, /批准|授权|合并|花钱|写回|拆/);
  // The templates do not say a manager leads or splits work either.
  for (const p of FIXTURE_ORG_PRESETS.presets) {
    const words = [p.summary, ...p.document.positions.flatMap((x) => (x.id === 'pos.manager' ? [x.duties.summary, ...x.duties.items, ...x.duties.tags] : []))].join('|');
    assert.doesNotMatch(words, /带队|带领|拆/, p.key);
  }
});

test('wording: the page always shows the state and the two standing facts, also when unavailable', () => {
  const dir = new URL('../src/components/org/', import.meta.url);
  const tab = readFileSync(new URL('OrgSettingsTab.tsx', dir), 'utf8');
  assert.match(tab, /org\.enforced \? ORG_TEXT\.active : ORG_TEXT\.inactive\b/);
  assert.equal(tab.match(/<AlwaysTrue \/>/g)?.length, 2);
  // Saving never switches enforcement on by itself.
  assert.match(tab, /await send\(org\.enforced\)/);
  // Salaries follow the position whether or not restrictions are in effect, so no text calls it a mere title. The
  // salary factor is named in these two sentences only: a field for it waits for its own block.
  const said = [ORG_TEXT.inactiveBody, '派工和复核回到没有职位时的样子，小世界里的工资仍按职位的工资系数算。设好的权限会留着。'];
  const pages = readdirSync(dir).map((name) => ({ name, text: readFileSync(new URL(name, dir), 'utf8') }));
  for (const sentence of said) assert.equal(pages.filter((p) => p.text.includes(sentence)).length, 1, sentence);
  for (const { name, text } of pages) {
    assert.doesNotMatch(text, /只是头衔/, name);
    assert.doesNotMatch(said.reduce((rest, sentence) => rest.replace(sentence, ''), text), /工资系数/, name);
  }
});
